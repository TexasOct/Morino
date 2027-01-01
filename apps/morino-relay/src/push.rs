//! Cloudflare Worker Push Gateway backed by sharded SQLite Durable Objects
//! (`PushRegistry`), Web Crypto ES256/RS256 signing, and APNs HTTP/2 + FCM HTTP v1.

use std::cell::RefCell;

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use wasm_bindgen::prelude::*;
use worker::{
    Date, DurableObject, Env, Fetch, Headers, Method, Request, RequestInit, Response, Result,
    SqlStorageValue, State, durable_object, js_sys, wasm_bindgen_futures::JsFuture,
};

use crate::auth::{RelayRole, verify_authorization};

pub const PUSH_SCHEMA_VERSION: u32 = 1;
pub const MAX_PUSH_BODY_BYTES: usize = 4096;
pub const MAX_PUSH_DEVICE_TOKEN_LEN: usize = 512;
pub const DEFAULT_PUSH_RATE_LIMIT_PER_MIN: i64 = 60;
const APNS_JWT_TTL_SECS: u64 = 45 * 60;
const FCM_SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
const FCM_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

const HEADER_INTERNAL_ACTION: &str = "x-morino-push-action";
const HEADER_INTERNAL_REG_ID: &str = "x-morino-push-reg-id";
const HEADER_INTERNAL_AUTH: &str = "x-morino-push-auth";

#[wasm_bindgen(inline_js = r#"
export function morinoRandomHex(byteCount) {
  const buf = new Uint8Array(byteCount);
  globalThis.crypto.getRandomValues(buf);
  let out = "";
  for (let i = 0; i < buf.length; i++) {
    out += buf[i].toString(16).padStart(2, "0");
  }
  return out;
}

export async function morinoSignEs256(pkcs8Der, messageBytes) {
  const key = await globalThis.crypto.subtle.importKey(
    "pkcs8",
    pkcs8Der,
    { name: "ECDSA", namedCurve: "P-256" },
    false,
    ["sign"],
  );
  const sig = await globalThis.crypto.subtle.sign(
    { name: "ECDSA", hash: "SHA-256" },
    key,
    messageBytes,
  );
  return new Uint8Array(sig);
}

export async function morinoSignRs256(pkcs8Der, messageBytes) {
  const key = await globalThis.crypto.subtle.importKey(
    "pkcs8",
    pkcs8Der,
    { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const sig = await globalThis.crypto.subtle.sign(
    "RSASSA-PKCS1-v1_5",
    key,
    messageBytes,
  );
  return new Uint8Array(sig);
}
"#)]
extern "C" {
    #[wasm_bindgen(js_name = morinoRandomHex)]
    fn js_random_hex(byte_count: usize) -> String;

    #[wasm_bindgen(js_name = morinoSignEs256)]
    fn js_sign_es256(pkcs8_der: &js_sys::Uint8Array, message: &js_sys::Uint8Array)
        -> js_sys::Promise;

    #[wasm_bindgen(js_name = morinoSignRs256)]
    fn js_sign_rs256(pkcs8_der: &js_sys::Uint8Array, message: &js_sys::Uint8Array)
        -> js_sys::Promise;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RelayPushPlatform {
    Apns,
    Fcm,
}

impl RelayPushPlatform {
    fn as_str(self) -> &'static str {
        match self {
            Self::Apns => "apns",
            Self::Fcm => "fcm",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ApnsEnvironment {
    #[default]
    Production,
    Sandbox,
}

impl ApnsEnvironment {
    fn as_str(self) -> &'static str {
        match self {
            Self::Production => "production",
            Self::Sandbox => "sandbox",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PushRegisterRequest {
    schema: u32,
    platform: RelayPushPlatform,
    device_token: String,
    #[serde(default)]
    environment: ApnsEnvironment,
    #[serde(default)]
    rotate_send_token: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PushRegisterResponse {
    schema: u32,
    registration_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    send_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manage_token: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PushUnregisterResponse {
    schema: u32,
    deleted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PushSendPayload {
    schema: u32,
    backend_id: String,
    notification_id: String,
    revision: u64,
    template: String,
    disposition: String,
    severity: String,
    collapse_id: String,
    created_at_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PushSendResponse {
    schema: u32,
    delivered: bool,
}

#[derive(Deserialize)]
struct PushDeviceRow {
    send_token_hash: String,
    manage_token_hash: String,
    platform: String,
    device_token: String,
    environment: String,
    rate_window: i64,
    rate_count: i64,
}

#[derive(Deserialize)]
struct OAuthTokenResponse {
    access_token: String,
    #[serde(default = "default_expires_in")]
    expires_in: u64,
}

fn default_expires_in() -> u64 {
    3600
}

struct ApnsConfig {
    key_p8: String,
    key_id: String,
    team_id: String,
    topic: String,
}

struct FcmConfig {
    project_id: String,
    client_email: String,
    private_key: String,
}

fn env_secret_or_var(env: &Env, name: &str) -> Option<String> {
    env.secret(name)
        .ok()
        .map(|s| s.to_string())
        .or_else(|| env.var(name).ok().map(|v| v.to_string()))
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

fn push_dry_run(env: &Env) -> bool {
    env.var("PUSH_DRY_RUN")
        .ok()
        .is_some_and(|v| v.to_string().trim().eq_ignore_ascii_case("true"))
}

fn require_relay_auth(env: &Env) -> bool {
    env.var("PUSH_REQUIRE_RELAY_AUTH")
        .ok()
        .is_some_and(|v| v.to_string().trim().eq_ignore_ascii_case("true"))
}

fn apns_config(env: &Env) -> Option<ApnsConfig> {
    Some(ApnsConfig {
        key_p8: env_secret_or_var(env, "APNS_KEY_P8")?,
        key_id: env_secret_or_var(env, "APNS_KEY_ID")?,
        team_id: env_secret_or_var(env, "APNS_TEAM_ID")?,
        topic: env_secret_or_var(env, "APNS_TOPIC")?,
    })
}

fn fcm_config(env: &Env) -> Option<FcmConfig> {
    Some(FcmConfig {
        project_id: env_secret_or_var(env, "FCM_PROJECT_ID")?,
        client_email: env_secret_or_var(env, "FCM_CLIENT_EMAIL")?,
        private_key: env_secret_or_var(env, "FCM_PRIVATE_KEY")?,
    })
}

fn push_configured(env: &Env) -> bool {
    push_dry_run(env) || apns_config(env).is_some() || fcm_config(env).is_some()
}

fn rate_limit_per_min(env: &Env) -> i64 {
    env.var("PUSH_RATE_LIMIT_PER_MIN")
        .ok()
        .and_then(|v| v.to_string().trim().parse::<i64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_PUSH_RATE_LIMIT_PER_MIN)
}

fn json_response(status: u16, body: &str) -> Result<Response> {
    let headers = Headers::new();
    headers.set("content-type", "application/json")?;
    Ok(Response::ok(body.to_owned())?
        .with_status(status)
        .with_headers(headers))
}

fn error_response(status: u16, message: &str) -> Result<Response> {
    let body = serde_json::json!({ "error": message }).to_string();
    json_response(status, &body)
}

fn parse_bearer_token(header: &str) -> Option<&str> {
    let trimmed = header.trim();
    let (scheme, token) = trimmed.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

fn split_capability_token(token: &str) -> Option<(&str, &str)> {
    let (id, secret) = token.split_once('.')?;
    if !(16..=64).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if !(32..=128).contains(&secret.len()) || !secret.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return None;
    }
    Some((id, secret))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn hash_token_hex(token: &str) -> String {
    hex_lower(&Sha256::digest(token.as_bytes()))
}

fn verify_token_hash(token: &str, expected_hex: &str) -> bool {
    let actual = hash_token_hex(token);
    if actual.len() != expected_hex.len() {
        return false;
    }
    actual.as_bytes().ct_eq(expected_hex.as_bytes()).into()
}

fn generic_push_copy(template: &str) -> (&'static str, &'static str) {
    match template {
        "session_permission_needed" => ("Morino", "Approval required"),
        "session_input_needed" => ("Morino", "Input required"),
        "session_turn_completed" => ("Morino", "Session completed"),
        "session_turn_failed" => ("Morino", "Session failed"),
        "session_runtime_crashed" => ("Morino", "Session interrupted"),
        _ => ("Morino", "New notification"),
    }
}

fn build_apns_payload(req: &PushSendPayload) -> serde_json::Value {
    let (title, body) = generic_push_copy(&req.template);
    serde_json::json!({
        "aps": {
            "alert": {
                "title": title,
                "body": body,
            },
            "sound": "default",
        },
        "morino": {
            "backend_id": req.backend_id,
            "notification_id": req.notification_id,
            "revision": req.revision,
            "template": req.template,
            "disposition": req.disposition,
        },
    })
}

fn build_fcm_payload(device_token: &str, req: &PushSendPayload) -> serde_json::Value {
    let (title, body) = generic_push_copy(&req.template);
    let priority = if req.disposition == "task" || req.severity == "error" {
        "HIGH"
    } else {
        "NORMAL"
    };
    serde_json::json!({
        "message": {
            "token": device_token,
            "notification": {
                "title": title,
                "body": body,
            },
            "android": {
                "priority": priority,
                "notification": {
                    "tag": req.collapse_id,
                    "channel_id": "morino_notifications",
                },
            },
            "data": {
                "morino_backend_id": req.backend_id,
                "morino_notification_id": req.notification_id,
                "morino_revision": req.revision.to_string(),
                "morino_template": req.template,
                "morino_disposition": req.disposition,
            },
        },
    })
}

fn decode_pkcs8_pem(pem: &str) -> std::result::Result<Vec<u8>, &'static str> {
    let normalized = pem.replace("\\n", "\n");
    let mut b64 = String::new();
    for line in normalized.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("-----") {
            continue;
        }
        b64.push_str(trimmed);
    }
    STANDARD
        .decode(b64.as_bytes())
        .map_err(|_| "invalid PKCS#8 private key PEM")
}

async fn sign_jwt_es256(
    pkcs8_pem: &str,
    key_id: &str,
    team_id: &str,
    now_unix: u64,
) -> std::result::Result<String, String> {
    let der = decode_pkcs8_pem(pkcs8_pem).map_err(str::to_owned)?;
    let header = URL_SAFE_NO_PAD.encode(
        serde_json::json!({ "alg": "ES256", "kid": key_id })
            .to_string()
            .as_bytes(),
    );
    let claims = URL_SAFE_NO_PAD.encode(
        serde_json::json!({ "iss": team_id, "iat": now_unix })
            .to_string()
            .as_bytes(),
    );
    let signing_input = format!("{header}.{claims}");
    let der_arr = js_sys::Uint8Array::from(&der[..]);
    let msg_arr = js_sys::Uint8Array::from(signing_input.as_bytes());
    let sig_val = JsFuture::from(js_sign_es256(&der_arr, &msg_arr))
        .await
        .map_err(|e| format!("ES256 sign failed: {e:?}"))?;
    let sig_bytes = js_sys::Uint8Array::new(&sig_val).to_vec();
    Ok(format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig_bytes)))
}

async fn sign_jwt_rs256_fcm(
    pkcs8_pem: &str,
    client_email: &str,
    now_unix: u64,
) -> std::result::Result<String, String> {
    let der = decode_pkcs8_pem(pkcs8_pem).map_err(str::to_owned)?;
    let header = URL_SAFE_NO_PAD.encode(
        serde_json::json!({ "alg": "RS256", "typ": "JWT" })
            .to_string()
            .as_bytes(),
    );
    let claims = URL_SAFE_NO_PAD.encode(
        serde_json::json!({
            "iss": client_email,
            "scope": FCM_SCOPE,
            "aud": FCM_TOKEN_URL,
            "iat": now_unix,
            "exp": now_unix.saturating_add(3600),
        })
        .to_string()
        .as_bytes(),
    );
    let signing_input = format!("{header}.{claims}");
    let der_arr = js_sys::Uint8Array::from(&der[..]);
    let msg_arr = js_sys::Uint8Array::from(signing_input.as_bytes());
    let sig_val = JsFuture::from(js_sign_rs256(&der_arr, &msg_arr))
        .await
        .map_err(|e| format!("RS256 sign failed: {e:?}"))?;
    let sig_bytes = js_sys::Uint8Array::new(&sig_val).to_vec();
    Ok(format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig_bytes)))
}

async fn read_bounded_body(req: &mut Request) -> std::result::Result<Vec<u8>, (u16, &'static str)> {
    if let Ok(Some(len_str)) = req.headers().get("content-length") {
        let len = len_str.trim().parse::<usize>().unwrap_or(usize::MAX);
        if len > MAX_PUSH_BODY_BYTES {
            return Err((413, "payload too large"));
        }
    }
    let bytes = req
        .bytes()
        .await
        .map_err(|_| (400, "failed to read request body"))?;
    if bytes.len() > MAX_PUSH_BODY_BYTES {
        return Err((413, "payload too large"));
    }
    Ok(bytes)
}

async fn forward_to_shard(
    env: &Env,
    action: &str,
    registration_id: &str,
    auth_header: &str,
    body: Option<Vec<u8>>,
) -> Result<Response> {
    let shard = format!("shard-{}", &registration_id[..2.min(registration_id.len())]);
    let ns = env.durable_object("PUSH_REGISTRY")?;
    let id = ns.id_from_name(&shard)?;
    let stub = id.get_stub()?;
    let headers = Headers::new();
    headers.set(HEADER_INTERNAL_ACTION, action)?;
    headers.set(HEADER_INTERNAL_REG_ID, registration_id)?;
    headers.set(HEADER_INTERNAL_AUTH, auth_header)?;
    headers.set("content-type", "application/json")?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post).with_headers(headers);
    if let Some(bytes) = body {
        init.with_body(Some(js_sys::Uint8Array::from(&bytes[..]).into()));
    }
    let do_req = Request::new_with_init(&format!("https://push.internal/{action}"), &init)?;
    stub.fetch_with_request(do_req).await
}

pub async fn handle_register(mut req: Request, env: &Env) -> Result<Response> {
    if !push_configured(env) {
        return error_response(503, "push gateway not configured");
    }
    let auth_header = req.headers().get("authorization")?.unwrap_or_default();
    let body = match read_bounded_body(&mut req).await {
        Ok(bytes) => bytes,
        Err((code, msg)) => return error_response(code, msg),
    };
    let parsed: PushRegisterRequest = match serde_json::from_slice(&body) {
        Ok(val) => val,
        Err(_) => return error_response(400, "invalid push register payload"),
    };
    if parsed.schema != PUSH_SCHEMA_VERSION {
        return error_response(400, "unsupported push register schema");
    }
    if parsed.device_token.is_empty()
        || parsed.device_token.len() > MAX_PUSH_DEVICE_TOKEN_LEN
        || !parsed.device_token.bytes().all(|b| (0x21..=0x7e).contains(&b))
    {
        return error_response(400, "invalid device_token");
    }

    let registration_id = if let Some(bearer) = parse_bearer_token(&auth_header) {
        let Some((reg_id, _)) = split_capability_token(bearer) else {
            return error_response(401, "invalid manage token");
        };
        reg_id.to_owned()
    } else {
        if require_relay_auth(env) {
            let Some(secret) = env_secret_or_var(env, "RELAY_SECRET") else {
                return error_response(500, "relay secret not configured");
            };
            let now_unix = Date::now().as_millis() / 1000;
            if verify_authorization(secret.as_bytes(), &auth_header, RelayRole::Client, now_unix)
                .is_err()
            {
                return error_response(401, "relay authorization required");
            }
        }
        js_random_hex(16)
    };
    forward_to_shard(env, "register", &registration_id, &auth_header, Some(body)).await
}

pub async fn handle_unregister(req: Request, env: &Env) -> Result<Response> {
    if !push_configured(env) {
        return error_response(503, "push gateway not configured");
    }
    let auth_header = req.headers().get("authorization")?.unwrap_or_default();
    let Some(bearer) = parse_bearer_token(&auth_header) else {
        return error_response(401, "missing manage token");
    };
    let Some((reg_id, _)) = split_capability_token(bearer) else {
        return error_response(401, "invalid manage token");
    };
    forward_to_shard(env, "unregister", reg_id, &auth_header, None).await
}

pub async fn handle_send(mut req: Request, env: &Env) -> Result<Response> {
    if !push_configured(env) {
        return error_response(503, "push gateway not configured");
    }
    let auth_header = req.headers().get("authorization")?.unwrap_or_default();
    let Some(bearer) = parse_bearer_token(&auth_header) else {
        return error_response(401, "missing send token");
    };
    let Some((reg_id, _)) = split_capability_token(bearer) else {
        return error_response(410, "invalid or expired send token");
    };
    let body = match read_bounded_body(&mut req).await {
        Ok(bytes) => bytes,
        Err((code, msg)) => return error_response(code, msg),
    };
    forward_to_shard(env, "send", reg_id, &auth_header, Some(body)).await
}

enum UpstreamResult {
    Delivered,
    InvalidToken,
    RateLimited,
    UpstreamError(String),
}

#[durable_object]
pub struct PushRegistry {
    state: State,
    env: Env,
    apns_jwt_cache: RefCell<Option<(u64, String)>>,
    fcm_token_cache: RefCell<Option<(u64, String)>>,
}

impl PushRegistry {
    fn init_schema(&self) -> Result<()> {
        self.state.storage().sql().exec(
            "CREATE TABLE IF NOT EXISTS push_devices (
                registration_id TEXT PRIMARY KEY,
                send_token_hash TEXT NOT NULL,
                manage_token_hash TEXT NOT NULL,
                platform TEXT NOT NULL,
                device_token TEXT NOT NULL,
                environment TEXT NOT NULL,
                updated_at INTEGER NOT NULL,
                rate_window INTEGER NOT NULL,
                rate_count INTEGER NOT NULL
            )",
            None,
        )?;
        Ok(())
    }

    fn load_device(&self, reg_id: &str) -> Result<Option<PushDeviceRow>> {
        let rows: Vec<PushDeviceRow> = self
            .state
            .storage()
            .sql()
            .exec(
                "SELECT send_token_hash, manage_token_hash, platform, device_token, environment, rate_window, rate_count
                 FROM push_devices WHERE registration_id = ? LIMIT 1",
                vec![SqlStorageValue::String(reg_id.to_owned())],
            )?
            .to_array()?;
        Ok(rows.into_iter().next())
    }

    fn delete_device_cas(&self, reg_id: &str, send_token_hash: &str) -> Result<()> {
        self.state.storage().sql().exec(
            "DELETE FROM push_devices WHERE registration_id = ? AND send_token_hash = ?",
            vec![
                SqlStorageValue::String(reg_id.to_owned()),
                SqlStorageValue::String(send_token_hash.to_owned()),
            ],
        )?;
        Ok(())
    }

    async fn get_apns_jwt(&self, cfg: &ApnsConfig, now_unix: u64) -> std::result::Result<String, String> {
        if let Some((expires_at, jwt)) = self.apns_jwt_cache.borrow().as_ref()
            && now_unix < *expires_at
        {
            return Ok(jwt.clone());
        }
        let jwt = sign_jwt_es256(&cfg.key_p8, &cfg.key_id, &cfg.team_id, now_unix).await?;
        *self.apns_jwt_cache.borrow_mut() = Some((now_unix.saturating_add(APNS_JWT_TTL_SECS), jwt.clone()));
        Ok(jwt)
    }

    async fn get_fcm_access_token(&self, cfg: &FcmConfig, now_unix: u64) -> std::result::Result<String, String> {
        if let Some((expires_at, token)) = self.fcm_token_cache.borrow().as_ref()
            && now_unix < *expires_at
        {
            return Ok(token.clone());
        }
        let assertion = sign_jwt_rs256_fcm(&cfg.private_key, &cfg.client_email, now_unix).await?;
        let form = format!(
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={assertion}"
        );
        let headers = Headers::new();
        headers
            .set("content-type", "application/x-www-form-urlencoded")
            .map_err(|e| e.to_string())?;
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(headers)
            .with_body(Some(JsValue::from_str(&form)));
        let req = Request::new_with_init(FCM_TOKEN_URL, &init).map_err(|e| e.to_string())?;
        let mut resp = Fetch::Request(req)
            .send()
            .await
            .map_err(|e| format!("FCM OAuth request failed: {e}"))?;
        let status = resp.status_code();
        let text = resp.text().await.unwrap_or_default();
        if !(200..=299).contains(&status) {
            return Err(format!("FCM OAuth failed ({status})"));
        }
        let parsed: OAuthTokenResponse =
            serde_json::from_str(&text).map_err(|_| "invalid FCM OAuth response".to_owned())?;
        let ttl = parsed.expires_in.saturating_sub(120).max(60);
        *self.fcm_token_cache.borrow_mut() = Some((now_unix.saturating_add(ttl), parsed.access_token.clone()));
        Ok(parsed.access_token)
    }

    async fn send_apns(
        &self,
        device_token: &str,
        environment: &str,
        payload: &PushSendPayload,
        now_unix: u64,
    ) -> UpstreamResult {
        let Some(cfg) = apns_config(&self.env) else {
            return UpstreamResult::UpstreamError("APNs not configured".into());
        };
        let jwt = match self.get_apns_jwt(&cfg, now_unix).await {
            Ok(jwt) => jwt,
            Err(err) => return UpstreamResult::UpstreamError(err),
        };
        let host = if environment == "sandbox" {
            "https://api.sandbox.push.apple.com"
        } else {
            "https://api.push.apple.com"
        };
        let priority = if payload.disposition == "task" || payload.severity == "error" {
            "10"
        } else {
            "5"
        };
        let headers = Headers::new();
        let _ = headers.set("authorization", &format!("bearer {jwt}"));
        let _ = headers.set("apns-topic", &cfg.topic);
        let _ = headers.set("apns-push-type", "alert");
        let _ = headers.set("apns-priority", priority);
        let _ = headers.set("apns-collapse-id", &payload.collapse_id);
        let _ = headers.set("content-type", "application/json");
        let body = build_apns_payload(payload).to_string();
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(headers)
            .with_body(Some(JsValue::from_str(&body)));
        let Ok(req) = Request::new_with_init(&format!("{host}/3/device/{device_token}"), &init)
        else {
            return UpstreamResult::UpstreamError("failed to build APNs request".into());
        };
        let Ok(mut resp) = Fetch::Request(req).send().await else {
            return UpstreamResult::UpstreamError("APNs network error".into());
        };
        let status = resp.status_code();
        if status == 200 {
            return UpstreamResult::Delivered;
        }
        let text = resp.text().await.unwrap_or_default();
        if status == 410
            || (status == 400
                && (text.contains("BadDeviceToken")
                    || text.contains("Unregistered")
                    || text.contains("DeviceTokenNotForTopic")))
        {
            return UpstreamResult::InvalidToken;
        }
        if status == 429 {
            return UpstreamResult::RateLimited;
        }
        UpstreamResult::UpstreamError(format!("APNs HTTP {status}"))
    }

    async fn send_fcm(
        &self,
        device_token: &str,
        payload: &PushSendPayload,
        now_unix: u64,
    ) -> UpstreamResult {
        let Some(cfg) = fcm_config(&self.env) else {
            return UpstreamResult::UpstreamError("FCM not configured".into());
        };
        let access_token = match self.get_fcm_access_token(&cfg, now_unix).await {
            Ok(tok) => tok,
            Err(err) => return UpstreamResult::UpstreamError(err),
        };
        let headers = Headers::new();
        let _ = headers.set("authorization", &format!("Bearer {access_token}"));
        let _ = headers.set("content-type", "application/json");
        let body = build_fcm_payload(device_token, payload).to_string();
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(headers)
            .with_body(Some(JsValue::from_str(&body)));
        let url = format!(
            "https://fcm.googleapis.com/v1/projects/{}/messages:send",
            cfg.project_id
        );
        let Ok(req) = Request::new_with_init(&url, &init) else {
            return UpstreamResult::UpstreamError("failed to build FCM request".into());
        };
        let Ok(mut resp) = Fetch::Request(req).send().await else {
            return UpstreamResult::UpstreamError("FCM network error".into());
        };
        let status = resp.status_code();
        if (200..=299).contains(&status) {
            return UpstreamResult::Delivered;
        }
        let text = resp.text().await.unwrap_or_default();
        if status == 404
            || (status == 400
                && (text.contains("UNREGISTERED") || text.contains("INVALID_ARGUMENT")))
        {
            return UpstreamResult::InvalidToken;
        }
        if status == 429 {
            return UpstreamResult::RateLimited;
        }
        UpstreamResult::UpstreamError(format!("FCM HTTP {status}"))
    }
}

impl DurableObject for PushRegistry {
    fn new(state: State, env: Env) -> Self {
        let registry = Self {
            state,
            env,
            apns_jwt_cache: RefCell::new(None),
            fcm_token_cache: RefCell::new(None),
        };
        let _ = registry.init_schema();
        registry
    }

    async fn fetch(&self, mut req: Request) -> Result<Response> {
        let action = req
            .headers()
            .get(HEADER_INTERNAL_ACTION)?
            .unwrap_or_default();
        let reg_id = req
            .headers()
            .get(HEADER_INTERNAL_REG_ID)?
            .unwrap_or_default();
        let auth_header = req
            .headers()
            .get(HEADER_INTERNAL_AUTH)?
            .unwrap_or_default();
        let now_unix = Date::now().as_millis() / 1000;

        match action.as_str() {
            "register" => {
                let bytes = match read_bounded_body(&mut req).await {
                    Ok(b) => b,
                    Err((code, msg)) => return error_response(code, msg),
                };
                let parsed: PushRegisterRequest = match serde_json::from_slice(&bytes) {
                    Ok(v) => v,
                    Err(_) => return error_response(400, "invalid push register payload"),
                };
                let sql = self.state.storage().sql();
                if let Some(bearer) = parse_bearer_token(&auth_header) {
                    let Some(existing) = self.load_device(&reg_id)? else {
                        return error_response(401, "unknown registration");
                    };
                    if !verify_token_hash(bearer, &existing.manage_token_hash) {
                        return error_response(401, "invalid manage token");
                    }
                    let (new_send_hash, rotated_token) = if parsed.rotate_send_token {
                        let tok = format!("{reg_id}.{}", js_random_hex(24));
                        (hash_token_hex(&tok), Some(tok))
                    } else {
                        (existing.send_token_hash, None)
                    };
                    sql.exec(
                        "UPDATE push_devices SET send_token_hash = ?, platform = ?, device_token = ?, environment = ?, updated_at = ?
                         WHERE registration_id = ?",
                        vec![
                            SqlStorageValue::String(new_send_hash),
                            SqlStorageValue::String(parsed.platform.as_str().to_owned()),
                            SqlStorageValue::String(parsed.device_token),
                            SqlStorageValue::String(parsed.environment.as_str().to_owned()),
                            SqlStorageValue::Integer(now_unix as i64),
                            SqlStorageValue::String(reg_id.clone()),
                        ],
                    )?;
                    let resp = PushRegisterResponse {
                        schema: PUSH_SCHEMA_VERSION,
                        registration_id: reg_id,
                        send_token: rotated_token,
                        manage_token: None,
                    };
                    json_response(200, &serde_json::to_string(&resp).unwrap_or_default())
                } else {
                    let send_token = format!("{reg_id}.{}", js_random_hex(24));
                    let manage_token = format!("{reg_id}.{}", js_random_hex(24));
                    sql.exec(
                        "INSERT INTO push_devices (registration_id, send_token_hash, manage_token_hash, platform, device_token, environment, updated_at, rate_window, rate_count)
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0)",
                        vec![
                            SqlStorageValue::String(reg_id.clone()),
                            SqlStorageValue::String(hash_token_hex(&send_token)),
                            SqlStorageValue::String(hash_token_hex(&manage_token)),
                            SqlStorageValue::String(parsed.platform.as_str().to_owned()),
                            SqlStorageValue::String(parsed.device_token),
                            SqlStorageValue::String(parsed.environment.as_str().to_owned()),
                            SqlStorageValue::Integer(now_unix as i64),
                            SqlStorageValue::Integer((now_unix / 60) as i64),
                        ],
                    )?;
                    let resp = PushRegisterResponse {
                        schema: PUSH_SCHEMA_VERSION,
                        registration_id: reg_id,
                        send_token: Some(send_token),
                        manage_token: Some(manage_token),
                    };
                    json_response(200, &serde_json::to_string(&resp).unwrap_or_default())
                }
            }
            "unregister" => {
                let Some(bearer) = parse_bearer_token(&auth_header) else {
                    return error_response(401, "missing manage token");
                };
                let Some(existing) = self.load_device(&reg_id)? else {
                    return error_response(401, "unknown registration");
                };
                if !verify_token_hash(bearer, &existing.manage_token_hash) {
                    return error_response(401, "invalid manage token");
                }
                self.state.storage().sql().exec(
                    "DELETE FROM push_devices WHERE registration_id = ?",
                    vec![SqlStorageValue::String(reg_id)],
                )?;
                let resp = PushUnregisterResponse {
                    schema: PUSH_SCHEMA_VERSION,
                    deleted: true,
                };
                json_response(200, &serde_json::to_string(&resp).unwrap_or_default())
            }
            "send" => {
                let Some(bearer) = parse_bearer_token(&auth_header) else {
                    return error_response(401, "missing send token");
                };
                let bytes = match read_bounded_body(&mut req).await {
                    Ok(b) => b,
                    Err((code, msg)) => return error_response(code, msg),
                };
                let payload: PushSendPayload = match serde_json::from_slice(&bytes) {
                    Ok(v) => v,
                    Err(_) => return error_response(400, "invalid push send payload"),
                };
                if payload.schema != PUSH_SCHEMA_VERSION
                    || payload.backend_id.is_empty()
                    || payload.notification_id.is_empty()
                    || payload.collapse_id.is_empty()
                {
                    return error_response(400, "invalid push send fields");
                }
                let Some(existing) = self.load_device(&reg_id)? else {
                    return error_response(410, "registration not found");
                };
                if !verify_token_hash(bearer, &existing.send_token_hash) {
                    return error_response(410, "send token revoked or rotated");
                }
                let window = (now_unix / 60) as i64;
                let next_count = if existing.rate_window == window {
                    existing.rate_count.saturating_add(1)
                } else {
                    1
                };
                if next_count > rate_limit_per_min(&self.env) {
                    return error_response(429, "rate limit exceeded");
                }
                self.state.storage().sql().exec(
                    "UPDATE push_devices SET rate_window = ?, rate_count = ? WHERE registration_id = ?",
                    vec![
                        SqlStorageValue::Integer(window),
                        SqlStorageValue::Integer(next_count),
                        SqlStorageValue::String(reg_id.clone()),
                    ],
                )?;

                if push_dry_run(&self.env) {
                    let resp = PushSendResponse {
                        schema: PUSH_SCHEMA_VERSION,
                        delivered: true,
                    };
                    return json_response(200, &serde_json::to_string(&resp).unwrap_or_default());
                }

                let outcome = match existing.platform.as_str() {
                    "apns" => {
                        self.send_apns(&existing.device_token, &existing.environment, &payload, now_unix)
                            .await
                    }
                    "fcm" => self.send_fcm(&existing.device_token, &payload, now_unix).await,
                    _ => UpstreamResult::UpstreamError("unsupported push platform".into()),
                };
                match outcome {
                    UpstreamResult::Delivered => {
                        let resp = PushSendResponse {
                            schema: PUSH_SCHEMA_VERSION,
                            delivered: true,
                        };
                        json_response(200, &serde_json::to_string(&resp).unwrap_or_default())
                    }
                    UpstreamResult::InvalidToken => {
                        self.delete_device_cas(&reg_id, &existing.send_token_hash)?;
                        error_response(410, "device token unregistered")
                    }
                    UpstreamResult::RateLimited => error_response(429, "upstream rate limited"),
                    UpstreamResult::UpstreamError(msg) => error_response(502, &msg),
                }
            }
            _ => error_response(404, "unknown internal push action"),
        }
    }
}
