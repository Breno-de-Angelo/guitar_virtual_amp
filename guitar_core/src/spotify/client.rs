//! Blocking Spotify Web API client. Run requests on worker threads. Session
//! and scope queries are local and never wait for an HTTP request.
//!
//! Sign-in is Authorization Code with PKCE and a loopback redirect, sharing
//! the listener/PKCE helpers with the TONE3000 client. Tokens are stored in
//! the app data dir with owner-only permissions and refreshed before they
//! expire; a revoked refresh token sends the user back to sign-in.
//!
//! A 429 immediately starts a cooldown shared by every clone. Transient 5xx
//! responses are retried for reads/PUTs, never for a non-idempotent player
//! POST. A rejected access token gets one refresh and retry.

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde_json::json;

use super::types::{
    Device, Devices, ErrorBody, LikedPage, Named, OAuthErrorBody, Paging, PlayHistory,
    PlaybackState, Playlist, PlaylistItem, Queue, SavedTrack, SearchKind, SearchPage, SearchResults,
    Track, User,
};
use super::{ACCOUNTS_BASE, API_BASE, SCOPES, SpotifyError, redirect_uri};
use crate::shared::i18n::tr;
use crate::shared::paths::app_data_dir;
use crate::tone3000::Tone3000Error;
use crate::tone3000::client::{
    Pkce, Session, new_pkce, random_token, url_encode, wait_for_callback,
};
use crate::tone3000::storage::{load_session, save_session};
use crate::trf;

const EXPIRY_MARGIN_SECS: u64 = 60;
/// Spotify documents Retry-After in seconds. Missing/invalid headers must
/// still suppress the 5-second playback poll and simultaneous UI requests.
const DEFAULT_COOLDOWN_SECS: u64 = 30;
const PAGE_SIZE: u32 = 50;
const SEARCH_LIMIT: usize = 10;
const MAX_PLAYLISTS: u32 = 1000;
const MAX_PLAYLIST_TRACKS: u32 = 2000;
/// The most `GET /me/player/recently-played` returns.
const RECENTLY_PLAYED: u32 = 50;
const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

const CALLBACK_PAGE_EN: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Spotify</title></head>\
<body style=\"font-family:sans-serif;text-align:center;padding-top:15vh\">\
<h2>Done</h2><p>You can close this tab and go back to Guitar Virtual Amp.</p></body></html>";
const CALLBACK_PAGE_PT: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Spotify</title></head>\
<body style=\"font-family:sans-serif;text-align:center;padding-top:15vh\">\
<h2>Pronto</h2><p>Pode fechar esta aba e voltar ao Guitar Virtual Amp.</p></body></html>";

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn session_path() -> Option<PathBuf> {
    app_data_dir().map(|dir| dir.join("spotify").join("session.json"))
}

/// Spotify IDs are base-62; anything else is refused before it can end up
/// in a URL path.
pub(crate) fn is_valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub(crate) fn authorize_url(
    client_id: &str,
    redirect_uri: &str,
    pkce: &Pkce,
    state: &str,
) -> String {
    let params = [
        ("client_id", client_id.to_string()),
        ("response_type", "code".to_string()),
        ("redirect_uri", redirect_uri.to_string()),
        ("code_challenge_method", "S256".to_string()),
        ("code_challenge", pkce.challenge.clone()),
        ("state", state.to_string()),
        ("scope", SCOPES.join(" ")),
    ];
    let query: Vec<String> = params
        .iter()
        .map(|(k, v)| format!("{k}={}", url_encode(v)))
        .collect();
    format!("{ACCOUNTS_BASE}/authorize?{}", query.join("&"))
}

/// Body for "play `track_uri`", inside `context_uri` (a playlist) when given
/// so Spotify keeps playing the rest of the playlist afterwards.
pub(crate) fn play_body(context_uri: Option<&str>, track_uri: &str) -> serde_json::Value {
    match context_uri {
        Some(context) => json!({ "context_uri": context, "offset": { "uri": track_uri } }),
        None => json!({ "uris": [track_uri] }),
    }
}

fn granted_scope(granted: Option<&str>, scope: &str) -> bool {
    granted
        .unwrap_or_default()
        .split_ascii_whitespace()
        .any(|s| s == scope)
}

/// Sessions saved before the app recorded scopes have `None`.
pub(crate) fn lacks_scopes(scope: Option<&str>) -> bool {
    SCOPES.iter().any(|s| !granted_scope(scope, s))
}

/// Keep a start time and duration rather than adding an untrusted header
/// to an Instant (even a huge, valid number of seconds must not overflow).
#[derive(Default)]
struct Cooldown(Option<(Instant, Duration)>);

impl Cooldown {
    fn remaining(&self, now: Instant) -> Duration {
        self.0.map_or(Duration::ZERO, |(start, wait)| {
            wait.saturating_sub(now.saturating_duration_since(start))
        })
    }

    fn observe(&mut self, now: Instant, retry_after: Option<&str>) -> SpotifyError {
        let seconds = retry_after
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&s| s > 0)
            .unwrap_or(DEFAULT_COOLDOWN_SECS);
        // Two already-in-flight requests may receive different Retry-Afters.
        let remaining = self.remaining(now).max(Duration::from_secs(seconds));
        self.0 = Some((now, remaining));
        Self::error(remaining)
    }

    fn check(&self, now: Instant) -> Result<(), SpotifyError> {
        let remaining = self.remaining(now);
        if remaining.is_zero() {
            Ok(())
        } else {
            Err(Self::error(remaining))
        }
    }

    fn error(remaining: Duration) -> SpotifyError {
        let seconds = remaining.as_secs().saturating_add(u64::from(remaining.subsec_nanos() != 0));
        SpotifyError::RateLimited { retry_after_secs: seconds }
    }
}

fn from_tone3000(error: Tone3000Error) -> SpotifyError {
    match error {
        Tone3000Error::Cancelled => SpotifyError::Cancelled,
        Tone3000Error::OAuth(message) => SpotifyError::OAuth(message),
        other => SpotifyError::Other(other.to_string()),
    }
}

fn http_error(e: ureq::Error) -> SpotifyError {
    SpotifyError::Http(e.to_string())
}

fn api_error(status: u16, body: &[u8]) -> SpotifyError {
    match serde_json::from_slice::<ErrorBody>(body) {
        Ok(parsed) => SpotifyError::Api {
            status: if parsed.error.status == 0 {
                status
            } else {
                parsed.error.status
            },
            message: parsed.error.message,
            reason: parsed.error.reason,
        },
        Err(_) => SpotifyError::Api {
            status,
            message: format!("HTTP {status}"),
            reason: None,
        },
    }
}

#[derive(Clone, Copy)]
enum Method {
    Get,
    Put,
    Post,
}

/// A sign-in with its loopback listener bound, waiting for the browser.
pub struct PendingSignIn {
    listener: TcpListener,
    pkce: Pkce,
    state: String,
    redirect_uri: String,
    epoch: u64,
    pub url: String,
}

impl PendingSignIn {
    /// Blocks until Spotify redirects back (or `cancel` is set / timeout).
    pub fn wait(self, client: &SpotifyClient, cancel: &AtomicBool) -> Result<(), SpotifyError> {
        let params =
            wait_for_callback(&self.listener, cancel, tr(CALLBACK_PAGE_EN, CALLBACK_PAGE_PT)).map_err(from_tone3000)?;
        if params.state.as_deref() != Some(self.state.as_str()) {
            return Err(SpotifyError::OAuth(
                tr(
                    "the response doesn't match this request (state)",
                    "a resposta não corresponde a este pedido (state)",
                )
                .into(),
            ));
        }
        if let Some(error) = params.error {
            return Err(match error.as_str() {
                "access_denied" => SpotifyError::OAuth(
                    tr("access denied on Spotify", "acesso negado no Spotify").into(),
                ),
                _ => SpotifyError::OAuth(error),
            });
        }
        let code = params
            .code
            .ok_or_else(|| SpotifyError::OAuth(
                    tr("Spotify didn't return a code", "o Spotify não devolveu um código").into(),
                ))?;
        client.exchange_code(&code, &self.pkce.verifier, &self.redirect_uri, self.epoch, cancel)
    }
}

struct SessionState {
    /// Changes on interactive sign-in, sign-out or invalidation, not refresh.
    epoch: u64,
    /// Each successful refresh publishes a distinct token snapshot, even
    /// if Spotify happens to return the same access token string.
    session: Option<Arc<Session>>,
    /// A save/remove failure must be visible without printing credentials.
    storage_notice: Option<String>,
}

impl SessionState {
    fn check_epoch(&self, epoch: u64) -> Result<(), SpotifyError> {
        if self.epoch == epoch {
            Ok(())
        } else {
            Err(SpotifyError::Cancelled)
        }
    }
}

struct Inner {
    agent: ureq::Agent,
    client_id: String,
    redirect_port: u16,
    auth: Mutex<SessionState>,
    /// Only workers acquire this; UI state queries need only `auth`.
    refresh: Mutex<()>,
    cooldown: Mutex<Cooldown>,
    session_path: Option<PathBuf>,
    #[cfg(test)]
    loopback_port: Option<u16>,
}

/// Cheap to clone; clones share the session.
#[derive(Clone)]
pub struct SpotifyClient {
    inner: Arc<Inner>,
}

#[derive(serde::Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    scope: Option<String>,
}

impl SpotifyClient {
    pub fn new(client_id: String, redirect_port: u16) -> Self {
        let session_path = session_path();
        let session = session_path.as_deref().and_then(load_session);
        Self::with_session(client_id, redirect_port, session, session_path)
    }

    pub(crate) fn with_session(
        client_id: String,
        redirect_port: u16,
        session: Option<Session>,
        session_path: Option<PathBuf>,
    ) -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent(concat!("guitar_virtual_amp/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            inner: Arc::new(Inner {
                agent: ureq::Agent::new_with_config(config),
                client_id,
                redirect_port,
                auth: Mutex::new(SessionState { epoch: 0, session: session.map(Arc::new), storage_notice: None }),
                refresh: Mutex::new(()),
                cooldown: Mutex::new(Cooldown::default()),
                session_path,
                #[cfg(test)]
                loopback_port: None,
            }),
        }
    }

    pub fn take_storage_notice(&self) -> Option<String> {
        self.inner.auth.lock().unwrap().storage_notice.take()
    }

    pub fn is_signed_in(&self) -> bool {
        self.inner.auth.lock().unwrap().session.is_some()
    }

    /// Whether this session actually granted this exact permission (not
    /// whether the app requested it in the current version).
    pub fn has_scope(&self, scope: &str) -> bool {
        self.inner.auth.lock().unwrap().session.as_ref()
            .is_some_and(|s| granted_scope(s.scope.as_deref(), scope))
    }

    /// Signed in, but without some of the permissions the app now asks for
    /// (the session predates them): connecting again grants them.
    pub fn lacks_scopes(&self) -> bool {
        self.inner.auth.lock().unwrap().session.as_ref()
            .is_some_and(|s| lacks_scopes(s.scope.as_deref()))
    }

    /// Forgets the tokens, on disk too. Revoking the app's access entirely
    /// is done by the user at spotify.com/account/apps.
    pub fn sign_out(&self) {
        self.clear_session(&mut self.inner.auth.lock().unwrap());
    }

    // Order the on-disk write/removal with the in-memory change. In
    // particular a stale refresh cannot recreate session.json after sign-out.
    fn clear_session(&self, state: &mut SessionState) {
        state.epoch += 1;
        state.session = None;
        if let Some(path) = &self.inner.session_path
            && let Err(e) = std::fs::remove_file(path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            state.storage_notice = Some(trf!(
                "Could not delete the saved Spotify session: {e}. Revoke access at spotify.com/account/apps.",
                "Não foi possível apagar a sessão salva do Spotify: {e}. Revogue o acesso em spotify.com/account/apps."
            ));
        }
    }

    fn store_session(&self, state: &mut SessionState, session: Session) {
        if let Some(path) = &self.inner.session_path
            && let Err(e) = save_session(path, &session)
        {
            state.storage_notice = Some(trf!(
                "Connected, but the Spotify session could not be saved: {e}. You may need to sign in next time.",
                "Conectado, mas não foi possível salvar a sessão do Spotify: {e}. Pode ser preciso conectar de novo na próxima vez."
            ));
        }
        state.session = Some(Arc::new(session));
    }

    pub fn begin_sign_in(&self) -> Result<PendingSignIn, SpotifyError> {
        let epoch = self.inner.auth.lock().unwrap().epoch;
        let port = self.inner.redirect_port;
        let mut attempt = 0;
        let listener = loop {
            match TcpListener::bind(("127.0.0.1", port)) {
                Ok(listener) => break listener,
                Err(e) if attempt < 6 && e.kind() == std::io::ErrorKind::AddrInUse => {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => {
                    return Err(SpotifyError::Other(trf!(
                        "could not listen on 127.0.0.1:{port} for the sign-in callback: {e}",
                        "não foi possível escutar em 127.0.0.1:{port} para o retorno do login: {e}"
                    )));
                }
            }
        };
        let redirect_uri = redirect_uri(port);
        let pkce = new_pkce().map_err(from_tone3000)?;
        let state = random_token(16).map_err(from_tone3000)?;
        let url = authorize_url(&self.inner.client_id, &redirect_uri, &pkce, &state);
        Ok(PendingSignIn {
            listener,
            pkce,
            state,
            redirect_uri,
            epoch,
            url,
        })
    }

    fn endpoint(&self, base: &str, path: &str) -> String {
        #[cfg(test)]
        if let Some(port) = self.inner.loopback_port {
            let prefix = if base == API_BASE { "/v1" } else { "" };
            return format!("http://127.0.0.1:{port}{prefix}{path}");
        }
        format!("{base}{path}")
    }

    /// Remaining shared 429 cooldown, rounded up for the UI countdown.
    pub fn retry_after_secs(&self) -> Option<u64> {
        match self.check_cooldown() {
            Err(SpotifyError::RateLimited { retry_after_secs }) => Some(retry_after_secs),
            _ => None,
        }
    }

    fn check_cooldown(&self) -> Result<(), SpotifyError> {
        self.inner.cooldown.lock().unwrap().check(Instant::now())
    }

    fn rate_limited(&self, response: &ureq::http::Response<ureq::Body>) -> SpotifyError {
        let after = response.headers().get("retry-after").and_then(|h| h.to_str().ok());
        self.inner.cooldown.lock().unwrap().observe(Instant::now(), after)
    }

    fn post_token(&self, form: &[(&str, &str)]) -> Result<TokenResponse, SpotifyError> {
        self.check_cooldown()?;
        let mut response = self
            .inner
            .agent
            .post(self.endpoint(ACCOUNTS_BASE, "/api/token"))
            .send_form(form.iter().copied())
            .map_err(http_error)?;
        let status = response.status().as_u16();
        if status == 429 {
            return Err(self.rate_limited(&response));
        }
        if matches!(status, 401 | 403) {
            return Err(SpotifyError::NotSignedIn);
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_vec()
            .map_err(http_error)?;
        if (200..300).contains(&status) {
            return serde_json::from_slice(&body)
                .map_err(|e| SpotifyError::Other(trf!(
                    "invalid token response: {e}",
                    "resposta de token inválida: {e}"
                )));
        }
        match serde_json::from_slice::<OAuthErrorBody>(&body) {
            Ok(err) if err.error == "invalid_grant" => Err(SpotifyError::NotSignedIn),
            Ok(err) => Err(SpotifyError::OAuth(
                err.error_description.unwrap_or(err.error),
            )),
            Err(_) => Err(SpotifyError::OAuth(trf!(
                "token request failed (HTTP {status})",
                "pedido de token falhou (HTTP {status})"
            ))),
        }
    }

    fn session_from(token: TokenResponse, previous: Option<&Session>) -> Session {
        Session {
            access_token: token.access_token,
            // Spotify may or may not rotate the refresh token.
            refresh_token: token
                .refresh_token
                .or_else(|| previous.map(|p| p.refresh_token.clone()))
                .unwrap_or_default(),
            expires_at: now_secs().saturating_add(token.expires_in.unwrap_or(3600)),
            scope: token.scope.or_else(|| previous.and_then(|p| p.scope.clone())),
        }
    }

    fn exchange_code(
        &self,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
        epoch: u64,
        cancel: &AtomicBool,
    ) -> Result<(), SpotifyError> {
        self.inner.auth.lock().unwrap().check_epoch(epoch)?;
        let token = self.post_token(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", &self.inner.client_id),
            ("code_verifier", verifier),
        ]);
        let mut state = self.inner.auth.lock().unwrap();
        state.check_epoch(epoch)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(SpotifyError::Cancelled);
        }
        let session = Self::session_from(token?, None);
        state.epoch += 1;
        self.store_session(&mut state, session);
        Ok(())
    }

    fn session(&self, epoch: u64) -> Result<Arc<Session>, SpotifyError> {
        let state = self.inner.auth.lock().unwrap();
        state.check_epoch(epoch)?;
        state.session.clone().ok_or(SpotifyError::NotSignedIn)
    }

    /// Serialize refreshes between workers, but never hold the UI-visible
    /// auth lock over HTTP. A concurrent 401 for the old snapshot can use
    /// the refresh already performed by another worker.
    fn refresh_if_needed(
        &self,
        epoch: u64,
        rejected: Option<&Arc<Session>>,
    ) -> Result<(), SpotifyError> {
        self.check_cooldown()?;
        let _worker = self.inner.refresh.lock().unwrap();
        let session = self.session(epoch)?;
        let needs_refresh = match rejected {
            Some(used) => Arc::ptr_eq(used, &session),
            None => session.expires_at <= now_secs() + EXPIRY_MARGIN_SECS,
        };
        if !needs_refresh {
            return Ok(());
        }
        let result = if session.refresh_token.trim().is_empty() {
            Err(SpotifyError::NotSignedIn)
        } else {
            self.post_token(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", &session.refresh_token),
                ("client_id", &self.inner.client_id),
            ])
        };
        let mut state = self.inner.auth.lock().unwrap();
        state.check_epoch(epoch)?;
        match result {
            Ok(token) => {
                self.store_session(&mut state, Self::session_from(token, Some(&session)));
                Ok(())
            }
            Err(SpotifyError::NotSignedIn) => {
                self.clear_session(&mut state);
                Err(SpotifyError::NotSignedIn)
            }
            Err(other) => Err(other),
        }
    }

    /// Sends one API request with auth, refresh-on-401 and retries.
    /// Returns the body, or `None` for an empty (204) response.
    fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<Option<Vec<u8>>, SpotifyError> {
        let url = self.endpoint(API_BASE, path);
        let epoch = self.inner.auth.lock().unwrap().epoch;
        self.refresh_if_needed(epoch, None)?;
        let mut retried_401 = false;
        let mut server_retries = 0;
        loop {
            let session = self.session(epoch)?;
            self.check_cooldown()?;
            let auth = format!("Bearer {}", session.access_token);
            let agent = &self.inner.agent;
            let result = match method {
                Method::Get => agent.get(&url).header("Authorization", &auth).call(),
                Method::Put | Method::Post => {
                    let request = match method {
                        Method::Put => agent.put(&url),
                        _ => agent.post(&url),
                    }
                    .header("Authorization", &auth);
                    match body {
                        Some(json) => request.send_json(json),
                        None => request.send_empty(),
                    }
                }
            };
            let mut response = result.map_err(http_error)?;
            let status = response.status().as_u16();
            if status == 429 {
                // Don't wait for the body or sleep on the worker. Gate all
                // clones immediately; the UI can show the wait and retry.
                return Err(self.rate_limited(&response));
            }
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_RESPONSE_BYTES)
                .read_to_vec()
                .map_err(http_error)?;
            self.inner.auth.lock().unwrap().check_epoch(epoch)?;
            match status {
                200..=299 => return Ok((!bytes.is_empty() && status != 204).then_some(bytes)),
                401 => {
                    let error = api_error(status, &bytes);
                    if error.is_missing_scope() {
                        return Err(error); // Refresh cannot grant new permissions.
                    }
                    if retried_401 {
                        let mut state = self.inner.auth.lock().unwrap();
                        if state.session.as_ref().is_some_and(|s| Arc::ptr_eq(s, &session)) {
                            self.clear_session(&mut state);
                            return Err(SpotifyError::NotSignedIn);
                        }
                        return Err(SpotifyError::Cancelled); // Newer credentials won the race.
                    }
                    retried_401 = true;
                    self.refresh_if_needed(epoch, Some(&session))?;
                }
                // A 5xx can arrive *after* the player applied a POST. A replay
                // would enqueue the same track twice (or skip twice). A 401
                // above, in contrast, explicitly rejected the credentials.
                500 | 502 | 503 | 504 if !matches!(method, Method::Post) && server_retries < 2 => {
                    std::thread::sleep(Duration::from_secs(1u64 << server_retries));
                    server_retries += 1;
                }
                _ => return Err(api_error(status, &bytes)),
            }
        }
    }

    fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<Option<T>, SpotifyError> {
        match self.call(Method::Get, path, None)? {
            // Treat a JSON null like HTTP 204, just as we do for null
            // members of Spotify's paging and playback responses.
            Some(bytes) => serde_json::from_slice::<Option<T>>(&bytes)
                .map_err(|e| SpotifyError::Other(trf!(
                    "unexpected response from {path}: {e}",
                    "resposta inesperada de {path}: {e}"
                ))),
            None => Ok(None),
        }
    }

    pub fn current_user(&self) -> Result<User, SpotifyError> {
        self.get_json("/me")?
            .ok_or_else(|| SpotifyError::Other(tr("empty profile", "perfil vazio").into()))
    }

    /// Playlists the user owns or follows (`GET /me/playlists`).
    pub fn playlists(&self) -> Result<Vec<Playlist>, SpotifyError> {
        let mut all = Vec::new();
        let mut offset = 0;
        while offset < MAX_PLAYLISTS {
            let page: Paging<Playlist> = self
                .get_json(&format!("/me/playlists?limit={PAGE_SIZE}&offset={offset}"))?
                .unwrap_or_default();
            let count = page.items.len() as u32;
            all.extend(page.items);
            if page.next.is_none() || count == 0 {
                break;
            }
            offset += count;
        }
        Ok(all)
    }

    /// Tracks of a playlist the user owns or collaborates on
    /// (`GET /playlists/{id}/items`). Episodes, local files and unavailable
    /// tracks are left out.
    pub fn playlist_tracks(&self, playlist_id: &str) -> Result<Vec<Track>, SpotifyError> {
        if !is_valid_id(playlist_id) {
            return Err(SpotifyError::Other(
                tr("invalid playlist ID", "ID de playlist inválido").into(),
            ));
        }
        let mut tracks = Vec::new();
        let mut offset = 0;
        while offset < MAX_PLAYLIST_TRACKS {
            let path = format!(
                "/playlists/{playlist_id}/items?limit={PAGE_SIZE}&offset={offset}&additional_types=track"
            );
            let page: Paging<PlaylistItem> = self.get_json(&path)?.unwrap_or_default();
            let count = page.items.len() as u32;
            tracks.extend(
                page.items
                    .into_iter()
                    .filter_map(|i| i.item)
                    .filter(Track::is_playable_track),
            );
            if page.next.is_none() || count == 0 {
                break;
            }
            offset += count;
        }
        Ok(tracks)
    }

    /// One page, only on request. Never follow `next` (an external URL)
    /// and never advance by the filtered count: an entire page may be local.
    pub fn liked_songs(&self, offset: u32) -> Result<LikedPage, SpotifyError> {
        let path = format!("/me/tracks?limit={PAGE_SIZE}&offset={offset}");
        let page: Paging<Option<SavedTrack>> = self.get_json(&path)?.unwrap_or_default();
        let next_offset = if page.next.is_some() && !page.items.is_empty() {
            offset.checked_add(page.items.len() as u32)
        } else {
            None
        };
        let tracks = page.items.into_iter()
            .flatten()
            .filter(|entry| !entry.is_local)
            .filter_map(|entry| entry.track)
            .filter(Track::is_playable_track)
            .collect();
        Ok(LikedPage { tracks, next_offset })
    }

    /// Search exactly one catalog type; do not paginate development-mode results.
    pub fn search(&self, query: &str, kind: SearchKind) -> Result<SearchResults, SpotifyError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(SearchResults::default());
        }
        let api_type = match kind {
            SearchKind::Tracks => "track",
            SearchKind::Artists => "artist",
        };
        let path = format!("/search?q={}&type={api_type}&limit={SEARCH_LIMIT}", url_encode(query));
        let page: SearchPage = self.get_json(&path)?.unwrap_or_default();
        let mut results = SearchResults::default();
        match kind {
            SearchKind::Tracks => {
                results.tracks = page.tracks.unwrap_or_default().items.into_iter()
                    .flatten()
                    .filter(Track::is_playable_track)
                    .take(SEARCH_LIMIT)
                    .collect();
            }
            SearchKind::Artists => {
                results.artists = page.artists.unwrap_or_default().items.into_iter()
                    .flatten()
                    .filter(|a| is_valid_id(&a.id))
                    .take(SEARCH_LIMIT)
                    .collect();
            }
        }
        Ok(results)
    }

    /// The song playing and the ones queued after it, each once. This is
    /// how the songs of a Daily Mix or artist radio can be listed: the API
    /// doesn't give those playlists' items.
    pub fn queue(&self) -> Result<Vec<Track>, SpotifyError> {
        Ok(self.queue_snapshot()?.tracks())
    }

    /// One read of the actual queue. Both display modes project this same
    /// response; switching modes never fetches or modifies the queue.
    pub fn queue_snapshot(&self) -> Result<Queue, SpotifyError> {
        Ok(self.get_json::<Queue>("/me/player/queue")?.unwrap_or_default())
    }

    /// The last songs played, most recent first, with where they were
    /// played from. Episodes are left out.
    pub fn recently_played(&self) -> Result<Vec<PlayHistory>, SpotifyError> {
        let page: Paging<PlayHistory> = self
            .get_json(&format!("/me/player/recently-played?limit={RECENTLY_PLAYED}"))?
            .unwrap_or_default();
        Ok(page
            .items
            .into_iter()
            .filter(|h| h.track.is_playable_track())
            .collect())
    }

    /// Name of a playlist or artist (`kind` is `playlist` or `artist`).
    /// Spotify answers 404 for its algorithmic playlists (Daily Mix,
    /// radios) to development-mode apps.
    pub fn context_name(&self, kind: &str, id: &str) -> Result<String, SpotifyError> {
        if !is_valid_id(id) {
            return Err(SpotifyError::Other(tr("invalid ID", "ID inválido").into()));
        }
        let path = match kind {
            "playlist" => format!("/playlists/{id}?fields=name"),
            "artist" => format!("/artists/{id}"),
            _ => return Err(SpotifyError::Other(format!("{kind}?"))),
        };
        self.get_json::<Named>(&path)?
            .map(|n| n.name)
            .filter(|n| !n.is_empty())
            .ok_or_else(|| SpotifyError::Other(tr("no name", "sem nome").into()))
    }

    /// What's playing now; `None` when nothing is (HTTP 204).
    pub fn playback(&self) -> Result<Option<PlaybackState>, SpotifyError> {
        self.get_json("/me/player")
    }

    pub fn devices(&self) -> Result<Vec<Device>, SpotifyError> {
        Ok(self
            .get_json::<Devices>("/me/player/devices")?
            .unwrap_or_default()
            .devices)
    }

    /// Append one catalog track to the active Connect queue without starting,
    /// resuming, transferring or replacing playback. A success is an accepted
    /// command, not a guarantee of the track's precise position in the queue.
    pub fn enqueue_track(&self, track_id: &str) -> Result<(), SpotifyError> {
        if !is_valid_id(track_id) {
            return Err(SpotifyError::Other(tr("invalid track ID", "ID de música inválido").into()));
        }
        let uri = url_encode(&format!("spotify:track:{track_id}"));
        self.call(Method::Post, &format!("/me/player/queue?uri={uri}"), None).map(|_| ())
    }

    /// Transfer to exactly one Connect device. Omitting `play` preserves
    /// the current play/pause state on the destination device.
    pub fn transfer_playback(&self, device_id: &str) -> Result<(), SpotifyError> {
        if device_id.trim().is_empty() {
            return Err(SpotifyError::Other(
                tr("missing device ID", "ID do aparelho ausente").into(),
            ));
        }
        let body = json!({ "device_ids": [device_id] });
        self.call(Method::Put, "/me/player", Some(&body)).map(|_| ())
    }

    /// Start the artist context, rather than a single track or a playlist.
    pub fn play_artist(&self, id: &str) -> Result<(), SpotifyError> {
        if !is_valid_id(id) {
            return Err(SpotifyError::Other(
                tr("invalid artist ID", "ID do artista inválido").into(),
            ));
        }
        let body = json!({ "context_uri": format!("spotify:artist:{id}") });
        self.call(Method::Put, "/me/player/play", Some(&body)).map(|_| ())
    }

    fn device_query(device_id: Option<&str>) -> String {
        device_id
            .map(|id| format!("?device_id={}", url_encode(id)))
            .unwrap_or_default()
    }

    /// Plays `track_uri` (inside `context_uri` when given). If no device is
    /// active, retries on the first available one.
    pub fn play_track(
        &self,
        context_uri: Option<&str>,
        track_uri: &str,
    ) -> Result<(), SpotifyError> {
        match self.play_on(None, context_uri, track_uri) {
            Err(error) if error.is_no_active_device() => {
                let device = self
                    .devices()?
                    .into_iter()
                    .find(Device::transferable)
                    .ok_or(error)?;
                self.play_on(device.id.as_deref(), context_uri, track_uri)
            }
            other => other,
        }
    }

    /// One play request. A context Spotify refuses (e.g. a Daily Mix that
    /// has changed since) falls back to playing the track alone.
    fn play_on(
        &self,
        device_id: Option<&str>,
        context_uri: Option<&str>,
        track_uri: &str,
    ) -> Result<(), SpotifyError> {
        let path = format!("/me/player/play{}", Self::device_query(device_id));
        let body = play_body(context_uri, track_uri);
        match self.call(Method::Put, &path, Some(&body)) {
            Err(error @ SpotifyError::Api { status: 400 | 403 | 404, .. })
                if context_uri.is_some()
                    && !error.is_no_active_device()
                    && !error.is_premium_required() =>
            {
                self.call(Method::Put, &path, Some(&play_body(None, track_uri)))
                    .map(|_| ())
            }
            other => other.map(|_| ()),
        }
    }

    pub fn resume(&self) -> Result<(), SpotifyError> {
        self.call(Method::Put, "/me/player/play", None).map(|_| ())
    }

    pub fn pause(&self) -> Result<(), SpotifyError> {
        self.call(Method::Put, "/me/player/pause", None).map(|_| ())
    }

    pub fn next(&self) -> Result<(), SpotifyError> {
        self.call(Method::Post, "/me/player/next", None).map(|_| ())
    }

    pub fn previous(&self) -> Result<(), SpotifyError> {
        self.call(Method::Post, "/me/player/previous", None)
            .map(|_| ())
    }
}

#[cfg(test)]
pub(crate) mod offline_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tone3000::client::pkce_challenge;

    #[test]
    fn authorize_url_requests_pkce_and_only_the_needed_scopes() {
        let pkce = Pkce {
            verifier: "v".into(),
            challenge: pkce_challenge("v"),
        };
        let url = authorize_url("abc123", "http://127.0.0.1:47824/callback", &pkce, "st");
        assert!(url.starts_with("https://accounts.spotify.com/authorize?"));
        assert!(url.contains("client_id=abc123"));
        assert!(url.contains("response_type=code"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains(&format!("code_challenge={}", pkce.challenge)));
        assert!(url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A47824%2Fcallback"));
        assert_eq!(url.split_once("&scope=").unwrap().1, "playlist-read-private%20playlist-read-collaborative%20user-read-playback-state%20user-modify-playback-state%20user-read-currently-playing%20user-read-recently-played%20user-library-read");
        assert!(!url.contains("client_secret"));
    }

    #[test]
    fn sessions_without_the_new_scopes_ask_to_reconnect() {
        assert!(lacks_scopes(None));
        assert!(lacks_scopes(Some(
            "playlist-read-private playlist-read-collaborative user-read-playback-state user-modify-playback-state"
        )));
        assert!(!lacks_scopes(Some(&SCOPES.join(" "))));
        // A current session missing only the Liked Songs grant needs an upgrade.
        let old: Vec<_> = SCOPES.iter().copied().filter(|&s| s != "user-library-read").collect();
        assert!(lacks_scopes(Some(&old.join(" "))));
        // Order and extra scopes don't matter.
        let mut granted: Vec<&str> = SCOPES.to_vec();
        granted.reverse();
        granted.push("user-top-read");
        assert!(!lacks_scopes(Some(&granted.join(" "))));
    }

    #[test]
    fn a_refresh_keeps_the_scope_and_refresh_token_it_doesnt_repeat() {
        let previous = Session {
            access_token: "old".into(),
            refresh_token: "r1".into(),
            expires_at: 0,
            scope: Some("a b".into()),
        };
        let token = TokenResponse { access_token: "new".into(), refresh_token: None, expires_in: Some(10), scope: None };
        let fresh = SpotifyClient::session_from(token, Some(&previous));
        assert_eq!(fresh.refresh_token, "r1");
        assert_eq!(fresh.scope.as_deref(), Some("a b"));
        let token = TokenResponse {
            access_token: "x".into(),
            refresh_token: Some("r2".into()),
            expires_in: None,
            scope: Some("c".into()),
        };
        let fresh = SpotifyClient::session_from(token, Some(&previous));
        assert_eq!((fresh.refresh_token.as_str(), fresh.scope.as_deref()), ("r2", Some("c")));
    }

    #[test]
    fn ids_are_validated_before_use_in_paths() {
        assert!(is_valid_id("37i9dQZF1DXcBWIGoYBM5M"));
        assert!(!is_valid_id(""));
        assert!(!is_valid_id("../me"));
        assert!(!is_valid_id("abc?x=1"));
    }

    #[test]
    fn play_body_keeps_the_playlist_context() {
        assert_eq!(
            play_body(Some("spotify:playlist:p"), "spotify:track:t"),
            json!({"context_uri": "spotify:playlist:p", "offset": {"uri": "spotify:track:t"}})
        );
        assert_eq!(
            play_body(None, "spotify:track:t"),
            json!({"uris": ["spotify:track:t"]})
        );
    }

    #[test]
    fn cooldown_uses_the_later_deadline_and_never_allows_an_early_retry() {
        let start = Instant::now();
        let limited = |retry_after_secs| SpotifyError::RateLimited { retry_after_secs };
        let mut cooldown = Cooldown::default();
        assert_eq!(cooldown.check(start), Ok(()));
        assert_eq!(cooldown.observe(start, Some(" 7 ")), limited(7));
        let halfway = start + Duration::from_millis(2500);
        assert_eq!(cooldown.observe(halfway, Some("1")), limited(5));
        assert_eq!(cooldown.check(start + Duration::from_millis(6999)), Err(limited(1)));
        assert_eq!(cooldown.check(start + Duration::from_secs(7)), Ok(()));
        for header in [None, Some(""), Some("soon"), Some("0"), Some("-1")] {
            let mut cooldown = Cooldown::default();
            assert_eq!(cooldown.observe(start, header), limited(30));
        }
        let mut cooldown = Cooldown::default();
        assert_eq!(cooldown.observe(start, Some(&u64::MAX.to_string())), limited(u64::MAX));
    }

    #[test]
    fn api_errors_keep_status_message_and_reason() {
        let body = br#"{"error": {"status": 404, "message": "Player command failed: No active device found", "reason": "NO_ACTIVE_DEVICE"}}"#;
        let error = api_error(404, body);
        assert!(error.is_no_active_device());
        assert!(!error.is_missing_scope());
        assert!(api_error(401, br#"{"error": {"status": 401, "message": "Permissions missing"}}"#).is_missing_scope());
        assert!(api_error(403, br#"{"error": {"status": 403, "message": "Insufficient client scope"}}"#).is_missing_scope());
        assert!(!api_error(401, br#"{"error": {"status": 401, "message": "The access token expired"}}"#).is_missing_scope());
        let premium = api_error(403, br#"{"error": {"status": 403, "message": "Premium required", "reason": "PREMIUM_REQUIRED"}}"#);
        assert!(premium.to_string().contains("Premium"));
        assert_eq!(
            api_error(502, b"<html>bad gateway</html>"),
            SpotifyError::Api {
                status: 502,
                message: "HTTP 502".into(),
                reason: None
            }
        );
    }

    #[test]
    fn signed_out_client_refuses_requests_without_network() {
        let client = SpotifyClient::with_session("id".into(), 0, None, None);
        assert!(!client.is_signed_in());
        assert_eq!(client.playlists(), Err(SpotifyError::NotSignedIn));
        assert_eq!(client.queue(), Err(SpotifyError::NotSignedIn));
        assert_eq!(client.recently_played(), Err(SpotifyError::NotSignedIn));
        assert!(!client.lacks_scopes());
        assert!(client.context_name("playlist", "../x").is_err());
        assert_eq!(
            client.playlist_tracks("../x"),
            Err(SpotifyError::Other("invalid playlist ID".into()))
        );
    }
}
