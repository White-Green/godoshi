use crate::core::Config;
use crate::http::HttpClient;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::Deserialize;

pub const JWT_HEADER: &str = "cf-access-jwt-assertion";

#[derive(Clone)]
pub struct AccessSettings {
    pub team_domain: String,
    pub audience: String,
    pub email: String,
}

pub trait AccessConfig: Config + HttpClient {
    fn access_settings(&self) -> Option<AccessSettings>;
}

#[derive(Clone)]
pub struct CsrfToken(pub String);

impl CsrfToken {
    pub fn matches(&self, submitted: &str) -> bool {
        // Verify a digest rather than comparing the secret token byte by byte.
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, self.0.as_bytes());
        let expected = ring::hmac::sign(&key, self.0.as_bytes());
        ring::hmac::verify(&key, submitted.as_bytes(), expected.as_ref()).is_ok()
    }
}

#[derive(Deserialize)]
struct JwtHeader {
    alg: String,
    kid: String,
    #[serde(default)]
    crit: Vec<String>,
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    aud: Audience,
    exp: i64,
    nbf: Option<i64>,
    email: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
struct Certs {
    keys: Vec<Jwk>,
}

#[derive(Deserialize)]
struct Jwk {
    kid: String,
    kty: String,
    alg: Option<String>,
    #[serde(rename = "use")]
    key_use: Option<String>,
    n: String,
    e: String,
}

fn decode<T: for<'de> Deserialize<'de>>(value: &str) -> Result<T, &'static str> {
    let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| "invalid_encoding")?;
    serde_json::from_slice(&bytes).map_err(|_| "invalid_json")
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, &'static str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next().ok_or("missing_header")?;
    if values.next().is_some() {
        return Err("duplicate_header");
    }
    value.to_str().map_err(|_| "invalid_header")
}

fn origin(value: &str) -> Option<worker::Url> {
    let url = worker::Url::parse(value).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

fn validate_boundary(request: &Request<Body>, base_url: &str) -> Result<(), &'static str> {
    let expected = origin(base_url).ok_or("invalid_base_url")?;
    let authority = request
        .uri()
        .authority()
        .map(|v| v.as_str())
        .or_else(|| request.headers().get("host").and_then(|v| v.to_str().ok()))
        .ok_or("missing_host")?;
    let received = origin(&format!("https://{authority}")).ok_or("invalid_host")?;
    if received.origin() != expected.origin() || request.uri().scheme_str().is_some_and(|scheme| scheme != "https") {
        return Err("wrong_host");
    }
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        let submitted = header(request.headers(), "origin")?;
        if submitted != expected.origin().ascii_serialization() {
            return Err("wrong_origin");
        }
        if request.headers().contains_key("sec-fetch-site") && header(request.headers(), "sec-fetch-site")? != "same-origin" {
            return Err("cross_site_request");
        }
    }
    Ok(())
}

async fn authenticate<S: AccessConfig>(state: &S, headers: &HeaderMap) -> Result<CsrfToken, &'static str> {
    let config = state.access_settings().ok_or("missing_config")?;
    let team_domain = config.team_domain.trim_end_matches('/');
    let issuer = origin(team_domain).ok_or("invalid_team_domain")?;
    let host = issuer.host_str().ok_or("invalid_team_domain")?;
    if !host.ends_with(".cloudflareaccess.com") || issuer.port().is_some() || config.audience.trim().is_empty() || config.email.trim().is_empty() {
        return Err("invalid_config");
    }
    let token = header(headers, JWT_HEADER)?;
    if token.len() > 16_384 {
        return Err("token_too_large");
    }
    let parts: Vec<_> = token.split('.').collect();
    let [head, payload, signature] = parts.as_slice() else {
        return Err("invalid_token");
    };
    let jwt_header: JwtHeader = decode(head)?;
    if jwt_header.alg != "RS256" || jwt_header.kid.is_empty() || !jwt_header.crit.is_empty() {
        return Err("unsupported_header");
    }
    let claims: Claims = decode(payload)?;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let audience_matches = match &claims.aud {
        Audience::One(aud) => aud == &config.audience,
        Audience::Many(audiences) => audiences.contains(&config.audience),
    };
    if claims.iss != team_domain || !audience_matches || claims.exp <= now || claims.nbf.is_some_and(|nbf| nbf > now) {
        return Err("invalid_claims");
    }
    if !claims.email.trim().eq_ignore_ascii_case(config.email.trim()) {
        return Err("unauthorized_email");
    }
    if headers.contains_key("cf-access-authenticated-user-email")
        && !header(headers, "cf-access-authenticated-user-email")?
            .trim()
            .eq_ignore_ascii_case(claims.email.trim())
    {
        return Err("email_header_mismatch");
    }
    // Always use the configured team's keys, never a URL supplied by the token.
    let response = state
        .call(
            Request::builder()
                .uri(format!("{team_domain}/cdn-cgi/access/certs"))
                .body(Vec::new())
                .map_err(|_| "invalid_team_domain")?,
        )
        .await
        .map_err(|_| "certs_unavailable")?;
    if !response.status().is_success() || response.body().len() > 131_072 {
        return Err("certs_unavailable");
    }
    let certs: Certs = serde_json::from_slice(response.body()).map_err(|_| "invalid_certs")?;
    let key = certs.keys.iter().find(|key| key.kid == jwt_header.kid).ok_or("unknown_key")?;
    if key.kty != "RSA" || key.alg.as_deref().is_some_and(|alg| alg != "RS256") || key.key_use.as_deref().is_some_and(|usage| usage != "sig") {
        return Err("invalid_key");
    }
    let n = URL_SAFE_NO_PAD.decode(&key.n).map_err(|_| "invalid_key")?;
    let e = URL_SAFE_NO_PAD.decode(&key.e).map_err(|_| "invalid_key")?;
    let signature = URL_SAFE_NO_PAD.decode(signature).map_err(|_| "invalid_signature")?;
    RsaPublicKeyComponents { n: &n, e: &e }
        .verify(&RSA_PKCS1_2048_8192_SHA256, format!("{head}.{payload}").as_bytes(), &signature)
        .map_err(|_| "invalid_signature")?;
    // The bearer JWT is secret. Its domain-separated digest binds forms to this Access session
    // without putting the JWT itself in HTML or requiring a second authentication cookie.
    let digest = ring::digest::digest(&ring::digest::SHA256, format!("godoshi-admin-csrf:{token}").as_bytes());
    Ok(CsrfToken(URL_SAFE_NO_PAD.encode(digest.as_ref())))
}

pub async fn middleware<S: AccessConfig>(State(state): State<S>, mut request: Request<Body>, next: Next) -> Response {
    let result = match validate_boundary(&request, &state.base_url()) {
        Ok(()) => authenticate(&state, request.headers()).await,
        Err(reason) => Err(reason),
    };
    let mut response = match result {
        Ok(csrf) => {
            request.extensions_mut().insert(csrf);
            next.run(request).await
        }
        Err(reason) => {
            tracing::warn!(reason, "Operator access denied");
            (StatusCode::FORBIDDEN, "管理画面へのアクセスが拒否されました。").into_response()
        }
    };
    for (name, value) in [
        ("cache-control", "no-store"),
        ("x-frame-options", "DENY"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        (
            "content-security-policy",
            "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ),
    ] {
        response.headers_mut().insert(name, value.parse().unwrap());
    }
    response
}

#[cfg(test)]
mod tests;
