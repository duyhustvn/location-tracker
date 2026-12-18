use axum::http::{HeaderMap, StatusCode, header};
use chrono::Utc;
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::config::AppConfig;

type HmacSha256 = Hmac<Sha256>;

pub const ADMIN_COOKIE_NAME: &str = "lt_admin_session";
const SESSION_TTL_SECS: i64 = 86_400; // 24 hours

pub fn verify_device_bearer(headers: &HeaderMap, config: &AppConfig) -> Result<(), StatusCode> {
    if !config.auth_enabled {
        return Ok(());
    }
    let auth_header = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or(StatusCode::UNAUTHORIZED)?;

    let token = auth_header
        .strip_prefix("Bearer ")
        .or_else(|| auth_header.strip_prefix("bearer "))
        .ok_or(StatusCode::UNAUTHORIZED)?;

    if constant_time_eq(token.as_bytes(), config.device_api_token.as_bytes()) {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

pub fn create_admin_session_token(username: &str, secret: &str) -> String {
    let exp = Utc::now().timestamp() + SESSION_TTL_SECS;
    let payload = format!("{username}:{exp}");
    let sig = sign_payload(&payload, secret);
    format!("{payload}:{sig}")
}

pub fn verify_admin_session(headers: &HeaderMap, config: &AppConfig) -> Result<String, StatusCode> {
    if !config.auth_enabled {
        return Ok("anonymous".to_string());
    }

    let cookie_header = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .ok_or(StatusCode::UNAUTHORIZED)?;

    let token = cookie_header
        .split(';')
        .map(str::trim)
        .find_map(|pair| pair.strip_prefix(&format!("{ADMIN_COOKIE_NAME}=")))
        .ok_or(StatusCode::UNAUTHORIZED)?;

    verify_token_string(token, &config.admin_session_secret).ok_or(StatusCode::UNAUTHORIZED)
}

fn verify_token_string(token: &str, secret: &str) -> Option<String> {
    let mut parts = token.rsplitn(2, ':');
    let sig = parts.next()?;
    let payload = parts.next()?;

    let expected_sig = sign_payload(payload, secret);
    if !constant_time_eq(sig.as_bytes(), expected_sig.as_bytes()) {
        return None;
    }

    let mut payload_parts = payload.rsplitn(2, ':');
    let exp_str = payload_parts.next()?;
    let username = payload_parts.next()?;
    let exp: i64 = exp_str.parse().ok()?;

    if Utc::now().timestamp() > exp {
        return None;
    }
    Some(username.to_string())
}

fn sign_payload(payload: &str, secret: &str) -> String {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key size");
    mac.update(payload.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_token_roundtrip() {
        let secret = "test-secret-key-123456";
        let token = create_admin_session_token("admin", secret);
        assert_eq!(
            verify_token_string(&token, secret).as_deref(),
            Some("admin")
        );
        assert!(verify_token_string(&token, "wrong-secret").is_none());
    }
}
