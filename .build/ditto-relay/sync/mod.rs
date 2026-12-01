use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use ring::hmac;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use self::credential::{SealedKey, Vault};
use tokio::sync::Notify;
use url::Url;

use crate::event::{self, Event};
use crate::import::Importer;
use crate::relay::AppState;

mod credential;
mod network;

const BOOTSTRAP: &[&str] = &[
    "wss://purplepag.es",
    "wss://relay.ditto.pub",
    "wss://relay.nostr.band",
];
const PUBLIC_KINDS: &[u16] = &[
    0, 1, 3, 5, 6, 7, 16, 20, 21, 22, 1111, 1222, 1244, 1985, 9735, 10002, 30023, 30030, 30311,
];
const PAGE: usize = 128;
const BOUNDARY_LIMIT: usize = 2048;
const MAX_SOURCES_PER_LANE: usize = 6;
const RECHECK: u64 = 120;

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Settings {
    npub: String,
    #[serde(default)]
    mentions: bool,
    enabled: bool,
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Job {
    settings: Option<Settings>,
    #[serde(default)]
    credential: Option<Credential>,
    #[serde(default)]
    relay_list: Option<Event>,
    sources: BTreeMap<String, Progress>,
    discovery: Option<String>,
    updated_at: Option<u64>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Credential {
    key: SealedKey,
    relays: BTreeSet<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialInput {
    nsec: Option<String>,
    relays: Vec<String>,
}

#[derive(Serialize)]
struct Status {
    settings: Option<Settings>,
    sources: BTreeMap<String, Progress>,
    discovery: Option<String>,
    auth_available: bool,
    auth_saved: bool,
    auth_relays: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct Progress {
    since: u64,
    scan: Option<Scan>,
    stored: u64,
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
struct Scan {
    end: u64,
    until: u64,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
enum Lane {
    Authored,
    Mentions,
}

impl Lane {
    fn label(self) -> &'static str {
        match self {
            Self::Authored => "Posts",
            Self::Mentions => "Mentions",
        }
    }

    fn matches(self, event: &Event, key: &str) -> bool {
        match self {
            Self::Authored => event.pubkey == key,
            Self::Mentions => event.tags.iter().any(
                |tag| matches!(tag.as_slice(), [name, target, ..] if name == "p" && target == key),
            ),
        }
    }

    fn filter(self, key: &str, kinds: &[u16], since: u64, until: u64, limit: usize) -> Value {
        let mut filter = json!({"kinds": kinds, "since": since, "until": until, "limit": limit});
        filter[match self {
            Self::Authored => "authors",
            Self::Mentions => "#p",
        }] = json!([key]);
        filter
    }
}

pub struct Sync {
    path: PathBuf,
    job: Mutex<Job>,
    wake: Notify,
    password: hmac::Tag,
    vault: Option<Vault>,
}

impl Sync {
    pub fn open(path: PathBuf, password: &str, seed: Option<&str>) -> Arc<Self> {
        let job = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                tracing::warn!("ignoring unreadable sync settings: {error}");
                Job {
                    discovery: Some("Saved sync settings could not be read.".into()),
                    ..Job::default()
                }
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Job::default(),
            Err(error) => {
                tracing::warn!("could not read sync settings: {error}");
                Job {
                    discovery: Some("Saved sync settings could not be read.".into()),
                    ..Job::default()
                }
            }
        };
        Arc::new(Self {
            path,
            job: Mutex::new(job),
            wake: Notify::new(),
            vault: seed.filter(|seed| !seed.is_empty()).map(Vault::new),
            password: hmac::sign(&password_key(), password.as_bytes()),
        })
    }

    fn snapshot(&self) -> Job {
        self.job.lock().expect("sync settings lock").clone()
    }

    fn save(&self, current: &mut Job, next: Job) -> Result<()> {
        let temporary = self.path.with_extension("tmp");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&serde_json::to_vec(&next)?)?;
        file.sync_all()?;
        std::fs::rename(temporary, &self.path)?;
        *current = next;
        Ok(())
    }

    fn update(&self, mut settings: Settings) -> Result<Job, StatusCode> {
        settings.npub = settings.npub.trim().to_owned();
        decode_npub(&settings.npub).ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
        let mut current = self.job.lock().expect("sync settings lock");
        let mut next = current.clone();
        if current.settings.as_ref().map(|old| &old.npub) != Some(&settings.npub) {
            next = Job {
                credential: next.credential,
                ..Job::default()
            };
        }
        if !settings.mentions {
            next.sources
                .retain(|name, _| !name.starts_with("Mentions "));
        }
        next.settings = Some(settings);
        next.discovery = None;
        self.save(&mut current, next).map_err(|error| {
            tracing::warn!("could not save sync settings: {error}");
            StatusCode::INTERNAL_SERVER_ERROR
        })?;
        self.wake.notify_one();
        Ok(current.clone())
    }

    fn set_credential(&self, input: CredentialInput) -> Result<Job, StatusCode> {
        let vault = self.vault.as_ref().ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
        let mut current = self.job.lock().expect("sync settings lock");
        let mut next = current.clone();
        let nsec = input.nsec.map(Zeroizing::new);
        if nsec.is_none() && input.relays.is_empty() {
            next.credential = None;
        } else {
            if input.relays.is_empty() || input.relays.len() > MAX_SOURCES_PER_LANE * 2 {
                return Err(StatusCode::BAD_REQUEST);
            }
            let relays = input
                .relays
                .iter()
                .map(|url| {
                    network::relay_url(url.trim())
                        .filter(|url| url.scheme() == "wss")
                        .map(|url| url.to_string())
                        .ok_or(StatusCode::BAD_REQUEST)
                })
                .collect::<Result<_, _>>()?;
            let key = match nsec {
                Some(nsec) => {
                    let secret =
                        decode_key("nsec", nsec.trim()).ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
                    secp256k1::Keypair::from_secret_bytes(*secret)
                        .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
                    vault.seal(&secret).map_err(|error| {
                        tracing::warn!("could not save relay credential: {error}");
                        StatusCode::INTERNAL_SERVER_ERROR
                    })?
                }
                None => current
                    .credential
                    .as_ref()
                    .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?
                    .key
                    .clone(),
            };
            next.credential = Some(Credential { key, relays });
        }
        let affected: BTreeSet<&str> = current
            .credential
            .iter()
            .chain(next.credential.iter())
            .flat_map(|credential| credential.relays.iter().map(String::as_str))
            .collect();
        for (name, progress) in &mut next.sources {
            if name
                .split_once(' ')
                .is_some_and(|(_, url)| affected.contains(url))
            {
                progress.since = 0;
                progress.scan = None;
                progress.error = None;
            }
        }
        self.save(&mut current, next).map_err(|error| {
            tracing::warn!("could not save relay credential: {error}");
            StatusCode::INTERNAL_SERVER_ERROR
        })?;
        self.wake.notify_one();
        Ok(current.clone())
    }

    fn status(&self, job: Job) -> Status {
        Status {
            settings: job.settings,
            sources: job.sources,
            discovery: job.discovery,
            auth_available: self.vault.is_some(),
            auth_saved: job.credential.is_some(),
            auth_relays: job
                .credential
                .map(|credential| credential.relays)
                .unwrap_or_default(),
        }
    }

    fn progress(&self, settings: &Settings, change: impl FnOnce(&mut Job)) -> Result<()> {
        let mut current = self.job.lock().expect("sync settings lock");
        if current.settings.as_ref() != Some(settings) {
            return Ok(());
        }
        let mut next = current.clone();
        change(&mut next);
        next.updated_at = Some(u64::from(event::now()));
        self.save(&mut current, next)
    }

    pub async fn run(self: Arc<Self>, state: AppState) {
        loop {
            let pending = tokio::select! {
                biased;
                _ = state.shutdown.cancelled() => break,
                _ = self.wake.notified() => continue,
                pending = self.run_once(&state) => pending,
            };
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = self.wake.notified() => {},
                _ = tokio::time::sleep(Duration::from_secs(if pending { 4 } else { 60 })) => {},
            }
        }
    }

    async fn run_once(&self, state: &AppState) -> bool {
        let Some(settings) = self.snapshot().settings.filter(|settings| settings.enabled) else {
            return false;
        };
        let Some(key) = decode_npub(&settings.npub) else {
            return false;
        };
        match self.sync_account(state, &settings, &key).await {
            Ok(pending) => pending,
            Err(error) => {
                tracing::warn!("public sync paused this cycle: {error:#}");
                let _ = self.progress(&settings, |job| {
                    job.discovery =
                        Some("Sync could not save progress. Retrying automatically.".into());
                });
                false
            }
        }
    }

    async fn sync_account(&self, state: &AppState, settings: &Settings, key: &str) -> Result<bool> {
        let job = self.snapshot();
        let list = discover(key, job.relay_list).await;
        let credential = job.credential;
        let mut sources = list
            .clone()
            .map(|list| sources(list, settings.mentions))
            .unwrap_or_default();
        // Exclude this relay even if a public DNS record points back to it.
        let own_hosts: BTreeSet<_> = [&state.config.url]
            .into_iter()
            .chain(state.config.url_aliases.iter())
            .filter_map(|url| Url::parse(url).ok())
            .filter_map(|url| url.host_str().map(str::to_owned))
            .collect();
        sources.retain(|(_, url)| url.host_str().is_some_and(|name| !own_hosts.contains(name)));
        if sources.is_empty() {
            self.progress(settings, |job| {
                job.relay_list = list;
                job.sources.clear();
                job.discovery = Some(
                    "No usable NIP-65 relay list found. Discovery will retry automatically.".into(),
                );
            })?;
            return Ok(false);
        }
        let names: BTreeSet<_> = sources
            .iter()
            .map(|(lane, url)| source_name(*lane, url))
            .collect();
        self.progress(settings, |job| {
            job.discovery = None;
            job.relay_list = list;
            job.sources.retain(|name, _| names.contains(name));
            for name in &names {
                job.sources.entry(name.clone()).or_default();
            }
        })?;
        let kinds: Vec<_> = PUBLIC_KINDS
            .iter()
            .copied()
            .filter(|kind| !state.config.auth_kinds.contains(kind))
            .collect();
        let mut pending = false;
        for (lane, url) in sources {
            if self.snapshot().settings.as_ref() != Some(settings) {
                return Ok(false);
            }
            let name = source_name(lane, &url);
            let mut progress = self
                .snapshot()
                .sources
                .get(&name)
                .cloned()
                .unwrap_or_default();
            let signer = credential
                .as_ref()
                .filter(|item| item.relays.contains(url.as_str()))
                .map(|item| {
                    self.vault
                        .as_ref()
                        .context("encrypted relay key is unavailable")?
                        .open(&item.key)
                })
                .transpose();
            let result = match signer {
                Ok(signer) => {
                    sync_page(
                        state,
                        &url,
                        lane,
                        key,
                        &kinds,
                        &mut progress,
                        |url, filter, limit| {
                            let signer = signer.as_ref();
                            async move { network::query(&url, filter, limit, signer).await }
                        },
                    )
                    .await
                }
                Err(error) => Err(error),
            };
            match result {
                Ok(()) => {
                    progress.error = None;
                    pending |= progress.scan.is_some();
                }
                Err(error) => progress.error = Some(format!("{error:#}")),
            }
            self.progress(settings, |job| {
                job.sources.insert(name, progress);
            })?;
        }
        Ok(pending)
    }

    fn authorized(&self, headers: &HeaderMap) -> bool {
        headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .is_some_and(|candidate| {
                hmac::verify(
                    &password_key(),
                    candidate.as_bytes(),
                    self.password.as_ref(),
                )
                .is_ok()
            })
    }
}

fn password_key() -> hmac::Key {
    hmac::Key::new(
        hmac::HMAC_SHA256,
        b"ditto relay umbrel sync application password",
    )
}

fn source_name(lane: Lane, url: &Url) -> String {
    format!("{} {url}", lane.label())
}

fn decode_npub(npub: &str) -> Option<String> {
    decode_key("npub", npub).map(|key| hex::encode(key.as_ref()))
}

fn decode_key(prefix: &str, value: &str) -> Option<Zeroizing<[u8; 32]>> {
    const CHARSET: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    let data = value.strip_prefix(prefix)?.strip_prefix('1')?.as_bytes();
    if data.len() != 58 {
        return None;
    }
    let (mut acc, mut bits) = (0u32, 0);
    let mut bytes = Zeroizing::new([0; 32]);
    let mut index = 0;
    for &char in &data[..52] {
        let value = CHARSET.iter().position(|&entry| entry == char)? as u32;
        acc = (acc << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            bytes[index] = (acc >> bits) as u8;
            index += 1;
        }
    }
    let hex = Zeroizing::new(hex::encode(bytes.as_ref()));
    let encoded = Zeroizing::new(crate::landing::bech32(prefix, &hex)?);
    (encoded.as_str() == value).then_some(bytes)
}

fn relay_list(events: impl Iterator<Item = Event>, key: &str, now: u64) -> Option<Event> {
    events
        .filter(|event| {
            event.kind == 10002
                && event.pubkey == key
                && event.created_at <= now + 60
                && event.verify().is_ok()
        })
        .max_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| b.id.cmp(&a.id))
        })
}

fn sources(list: Event, mentions: bool) -> BTreeSet<(Lane, Url)> {
    let mut found = BTreeSet::new();
    let mut counts = [0; 2];
    for tag in list.tags {
        let [name, value, marker @ ..] = tag.as_slice() else {
            continue;
        };
        if name != "r" {
            continue;
        }
        let Some(url) = network::relay_url(value) else {
            continue;
        };
        for (index, lane, active, role) in [
            (0, Lane::Authored, true, "write"),
            (1, Lane::Mentions, mentions, "read"),
        ] {
            if active
                && counts[index] < MAX_SOURCES_PER_LANE
                && (marker.is_empty() || (marker.len() == 1 && marker[0] == role))
                && found.insert((lane, url.clone()))
            {
                counts[index] += 1;
            }
        }
    }
    found
}

async fn discover(key: &str, previous: Option<Event>) -> Option<Event> {
    let responses = futures_util::future::join_all(BOOTSTRAP.iter().map(|relay| async move {
        let url = Url::parse(relay).expect("built-in relay");
        network::query(
            &url,
            json!({"authors": [key], "kinds": [10002], "limit": 4}),
            4,
            None,
        )
        .await
        .unwrap_or_default()
    }))
    .await;
    relay_list(
        responses.into_iter().flatten().chain(previous),
        key,
        u64::from(event::now()),
    )
}

async fn sync_page<F>(
    state: &AppState,
    url: &Url,
    lane: Lane,
    key: &str,
    kinds: &[u16],
    progress: &mut Progress,
    query: impl Fn(Url, Value, usize) -> F,
) -> Result<()>
where
    F: std::future::Future<Output = Result<Vec<Event>>>,
{
    let end = u64::from(event::now());
    let mut scan = progress.scan.unwrap_or(Scan { end, until: end });
    let filter = |since, until, limit| lane.filter(key, kinds, since, until, limit);
    let mut events = query(url.clone(), filter(progress.since, scan.until, PAGE), PAGE)
        .await
        .context("public relay unavailable or refused the query")?;
    let valid = |event: &Event, since, until| {
        (since..=until).contains(&event.created_at)
            && kinds.contains(&event.kind)
            && lane.matches(event, key)
            && !event
                .tags
                .iter()
                .any(|tag| tag.first().is_some_and(|name| name == "-"))
            && event.verify().is_ok()
    };
    let queried_count = events.len();
    events.retain(|event| valid(event, progress.since, scan.until));
    ensure!(
        queried_count < PAGE || !events.is_empty(),
        "relay page contained no eligible events"
    );
    let Some(oldest) = events.iter().map(|event| event.created_at).min() else {
        progress.scan = None;
        progress.since = scan.end.saturating_sub(RECHECK);
        return Ok(());
    };
    if oldest == scan.until {
        let same_second = query(
            url.clone(),
            filter(oldest, oldest, BOUNDARY_LIMIT),
            BOUNDARY_LIMIT,
        )
        .await
        .context("could not complete a shared timestamp")?;
        ensure!(
            same_second.len() < BOUNDARY_LIMIT
                && !(events.len() == PAGE && same_second.len() <= PAGE),
            "history incomplete: relay limit at a shared timestamp"
        );
        events.extend(
            same_second
                .into_iter()
                .filter(|event| valid(event, oldest, oldest)),
        );
    }
    events.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    events.dedup_by(|a, b| a.id == b.id);
    let mut importer = Importer::new(state.store.clone(), state.writer.clone(), true);
    for event in events {
        importer.line(&serde_json::to_string(&event)?).await?;
    }
    let tally = importer.finish().await?;
    ensure!(
        !tally
            .refused
            .keys()
            .any(|reason| reason.starts_with("failed to store:")),
        "could not store all fetched events"
    );
    progress.stored += tally.stored + tally.archived;
    if oldest == scan.until && oldest == progress.since {
        progress.scan = None;
        progress.since = scan.end.saturating_sub(RECHECK);
    } else {
        scan.until = if oldest == scan.until {
            oldest - 1
        } else {
            oldest
        };
        progress.scan = Some(scan);
    }
    Ok(())
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/umbrel-sync", get(dashboard))
        .route("/umbrel-sync/api", get(status).put(configure))
        .route(
            "/umbrel-sync/api/credential",
            axum::routing::put(configure_credential),
        )
        .layer(DefaultBodyLimit::max(4096))
}

async fn dashboard() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::X_FRAME_OPTIONS, "DENY"),
        ],
        Html(include_str!("dashboard.html")),
    )
}

async fn status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    respond(&state, &headers, |sync| Ok(sync.snapshot()))
}

async fn configure(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(settings): Json<Settings>,
) -> Response {
    respond(&state, &headers, |sync| sync.update(settings))
}

async fn configure_credential(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(input): Json<CredentialInput>,
) -> Response {
    respond(&state, &headers, |sync| sync.set_credential(input))
}

fn respond(
    state: &AppState,
    headers: &HeaderMap,
    action: impl FnOnce(&Sync) -> Result<Job, StatusCode>,
) -> Response {
    let result = state
        .sync
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)
        .and_then(|sync| {
            if sync.authorized(headers) {
                action(sync).map(|job| sync.status(job))
            } else {
                Err(StatusCode::UNAUTHORIZED)
            }
        });
    let mut response = result.map(Json).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        "no-store".parse().expect("valid header"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::tests::signed;

    #[test]
    fn credential_stays_encrypted_and_can_be_removed_after_restart() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sync.json");
        let seed = "test umbrel app seed";
        let sync = Sync::open(path.clone(), "test password", Some(seed));
        let secret = [7; 32];
        let nsec = crate::landing::bech32("nsec", &hex::encode(secret)).unwrap();
        let result = sync
            .set_credential(CredentialInput {
                nsec: Some(nsec.clone()),
                relays: vec!["wss://relay.example.com".into()],
            })
            .unwrap();
        let public = serde_json::to_value(sync.status(result)).unwrap();
        assert_eq!(public["auth_saved"], true);
        assert_eq!(public["auth_relays"], json!(["wss://relay.example.com/"]));
        assert!(public.get("credential").is_none());
        let stored = std::fs::read_to_string(&path).unwrap();
        assert!(!stored.contains(&nsec));
        assert!(!stored.contains(&hex::encode(secret)));
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        drop(sync);

        let sync = Sync::open(path, "test password", Some(seed));
        let saved = sync.snapshot().credential.unwrap();
        assert!(Vault::new("wrong seed").open(&saved.key).is_err());
        assert_eq!(
            sync.vault
                .as_ref()
                .unwrap()
                .open(&saved.key)
                .unwrap()
                .to_secret_bytes(),
            secret
        );
        assert_eq!(
            sync.set_credential(CredentialInput {
                nsec: None,
                relays: vec!["ws://relay.example.com".into()],
            })
            .err(),
            Some(StatusCode::BAD_REQUEST)
        );
        let removed = sync
            .set_credential(CredentialInput {
                nsec: None,
                relays: Vec::new(),
            })
            .unwrap();
        assert!(removed.credential.is_none());
    }

    #[test]
    fn signed_nip65_list_selects_its_write_relays_for_posts_and_read_relays_for_mentions() {
        let preferred = signed(
            1,
            11,
            10002,
            vec![
                vec!["r", "wss://write.example.com/", "write"],
                vec!["r", "wss://read.example.com/", "read"],
                vec!["r", "wss://both.example.com/"],
                vec!["r", "ws://127.0.0.1/"],
            ],
            "",
        );
        let other_author = signed(2, 12, 10002, Vec::new(), "");
        let older = signed(1, 10, 10002, Vec::new(), "");
        let mut forged = preferred.clone();
        forged.created_at = 12;
        let chosen = relay_list(
            [other_author, older, forged, preferred.clone()].into_iter(),
            &preferred.pubkey,
            12,
        )
        .unwrap();
        let actual: Vec<_> = sources(chosen, true)
            .into_iter()
            .map(|(lane, url)| source_name(lane, &url))
            .collect();
        assert_eq!(
            actual,
            [
                "Posts wss://both.example.com/",
                "Posts wss://write.example.com/",
                "Mentions wss://both.example.com/",
                "Mentions wss://read.example.com/",
            ]
        );
    }

    #[tokio::test]
    async fn imports_only_eligible_signed_notes() {
        let (dir, store) = crate::store::tests::open();
        let config_path = dir.path().join("test.toml");
        std::fs::write(
            &config_path,
            "url = \"wss://local.example.com/\"\ndata_dir = \".\"\nsearch = false\n",
        )
        .unwrap();
        let config =
            crate::config::Config::load(Some(&config_path), &crate::config::Environment::default())
                .unwrap();
        let identity = secp256k1::Keypair::from_secret_bytes([3; 32]).unwrap();
        let state = AppState::new(config, identity, Arc::new(store), None, None);
        let now = u64::from(event::now()) - 10;
        let eligible = signed(1, now, 1, Vec::new(), "eligible");
        let protected = signed(1, now, 1, vec![vec!["-"]], "never import");
        let unrelated = signed(2, now, 1, Vec::new(), "different pubkey");
        let dm = signed(1, now, 4, Vec::new(), "direct message");
        let mut forged = eligible.clone();
        forged.content = "signature mismatch".into();
        let batch = vec![
            eligible.clone(),
            protected.clone(),
            unrelated.clone(),
            dm.clone(),
            forged,
        ];
        let mut progress = Progress::default();
        sync_page(
            &state,
            &Url::parse("wss://relay.example.com/").unwrap(),
            Lane::Authored,
            &eligible.pubkey,
            PUBLIC_KINDS,
            &mut progress,
            |_, filter, _| {
                assert_eq!(filter["authors"], json!([eligible.pubkey]));
                std::future::ready(Ok(batch.clone()))
            },
        )
        .await
        .unwrap();
        let txn = state.store.read().unwrap();
        for (event, expected) in [
            (eligible, true),
            (protected, false),
            (unrelated, false),
            (dm, false),
        ] {
            let id = event::decode_hex(&event.id).unwrap();
            assert_eq!(state.store.sig_of(&txn, &id).unwrap().is_some(), expected);
        }
        assert_eq!(progress.stored, 1);
    }
}
