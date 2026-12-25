//! Protects the management control API with an optional bearer/cookie admin token.
use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const SESSION_COOKIE_NAME: &str = "keybridge_admin";
const SESSION_COOKIE_MAX_AGE_SECS: u64 = 60 * 60 * 24 * 30;
const SESSION_DERIVATION_PREFIX: &[u8] = b"keybridge-admin-session:";

#[derive(Clone, Default)]
pub struct AdminAuth {
    expected_token: Option<String>,
    session_token: Option<String>,
}

impl AdminAuth {
    pub fn from_token(token: Option<String>) -> Self {
        let expected_token = token
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let session_token = expected_token.as_deref().map(derive_session_token);
        Self {
            expected_token,
            session_token,
        }
    }

    pub fn is_required(&self) -> bool {
        self.expected_token.is_some()
    }

    pub fn is_authorized(&self, headers: &HeaderMap) -> bool {
        let (Some(expected), Some(expected_session)) = (
            self.expected_token.as_deref(),
            self.session_token.as_deref(),
        ) else {
            return true;
        };
        if let Some(bearer) = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
        {
            if constant_time_eq(bearer.as_bytes(), expected.as_bytes()) {
                return true;
            }
        }
        if let Some(cookie) = extract_cookie(headers, SESSION_COOKIE_NAME) {
            if constant_time_eq(cookie.as_bytes(), expected_session.as_bytes()) {
                return true;
            }
        }
        false
    }

    fn verify_token(&self, supplied: &str) -> bool {
        match self.expected_token.as_deref() {
            Some(expected) => constant_time_eq(supplied.trim().as_bytes(), expected.as_bytes()),
            None => true,
        }
    }
}

pub fn router(auth: AdminAuth) -> Router {
    Router::new()
        .route("/__byok-api__/api/auth/status", get(status))
        .route("/__byok-api__/api/auth/login", post(login))
        .route("/__byok-api__/api/auth/logout", post(logout))
        .with_state(auth)
}

pub async fn require_admin(
    State(auth): State<AdminAuth>,
    request: Request,
    next: Next,
) -> Response {
    if auth.is_authorized(request.headers()) {
        return next.run(request).await;
    }
    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({
            "code": "unauthenticated",
            "message": "Authentication required",
        })),
    )
        .into_response()
}

#[derive(Debug, Serialize)]
struct AuthStatusResponse {
    required: bool,
    authenticated: bool,
}

#[derive(Debug, Deserialize)]
struct LoginRequest {
    token: String,
}

async fn status(State(auth): State<AdminAuth>, headers: HeaderMap) -> Json<AuthStatusResponse> {
    let required = auth.is_required();
    let authenticated = !required || auth.is_authorized(&headers);
    Json(AuthStatusResponse {
        required,
        authenticated,
    })
}

async fn login(
    State(auth): State<AdminAuth>,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Response {
    if !auth.is_required() {
        return Json(AuthStatusResponse {
            required: false,
            authenticated: true,
        })
        .into_response();
    }
    if !auth.verify_token(&body.token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({
                "code": "unauthenticated",
                "message": "Invalid access token",
            })),
        )
            .into_response();
    }
    let session_token = auth
        .session_token
        .as_deref()
        .expect("session token present when auth is required");
    let cookie = format_session_cookie(
        session_token,
        is_https(&headers),
        SESSION_COOKIE_MAX_AGE_SECS,
    );
    let mut response = Json(AuthStatusResponse {
        required: true,
        authenticated: true,
    })
    .into_response();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

async fn logout(State(auth): State<AdminAuth>, headers: HeaderMap) -> Response {
    let cookie = format_session_cookie("", is_https(&headers), 0);
    let mut response = Json(AuthStatusResponse {
        required: auth.is_required(),
        authenticated: !auth.is_required(),
    })
    .into_response();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

fn format_session_cookie(value: &str, secure: bool, max_age_secs: u64) -> String {
    let secure_attr = if secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE_NAME}={value}; Path=/__byok-api__; HttpOnly; SameSite=Lax; Max-Age={max_age_secs}{secure_attr}"
    )
}

fn is_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|proto| {
            proto
                .split(',')
                .next()
                .is_some_and(|first| first.trim().eq_ignore_ascii_case("https"))
        })
}

fn extract_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    for header_value in headers.get_all(header::COOKIE) {
        let Ok(raw) = header_value.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            let Some((key, value)) = pair.trim().split_once('=') else {
                continue;
            };
            if key.trim() == name {
                return Some(value.trim());
            }
        }
    }
    None
}

fn derive_session_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(SESSION_DERIVATION_PREFIX);
    hasher.update(token.as_bytes());
    hex::encode(hasher.finalize())
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0_u8, |acc, (l, r)| acc | (l ^ r))
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_when_token_is_unset_or_blank() {
        for raw in [None, Some(String::new()), Some("   ".into())] {
            let auth = AdminAuth::from_token(raw);
            assert!(!auth.is_required());
            assert!(auth.is_authorized(&HeaderMap::new()));
        }
    }

    #[test]
    fn accepts_bearer_or_derived_session_cookie_only() {
        let auth = AdminAuth::from_token(Some("super-secret-token".into()));
        assert!(auth.is_required());
        assert!(!auth.is_authorized(&HeaderMap::new()));

        let mut bearer = HeaderMap::new();
        bearer.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer super-secret-token"),
        );
        assert!(auth.is_authorized(&bearer));

        let mut wrong_bearer = HeaderMap::new();
        wrong_bearer.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer wrong-token"),
        );
        assert!(!auth.is_authorized(&wrong_bearer));

        let session = derive_session_token("super-secret-token");
        let mut cookie = HeaderMap::new();
        cookie.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("other=1; {SESSION_COOKIE_NAME}={session}")).unwrap(),
        );
        assert!(auth.is_authorized(&cookie));

        let mut raw_token_cookie = HeaderMap::new();
        raw_token_cookie.insert(
            header::COOKIE,
            HeaderValue::from_static("keybridge_admin=super-secret-token"),
        );
        assert!(!auth.is_authorized(&raw_token_cookie));
    }

    #[test]
    fn cookie_marks_secure_when_forwarded_over_https() {
        let mut headers = HeaderMap::new();
        assert!(!is_https(&headers));
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert!(is_https(&headers));
        assert!(format_session_cookie("abc", true, 60).contains("; Secure"));
        assert!(!format_session_cookie("abc", false, 60).contains("; Secure"));
    }
}
