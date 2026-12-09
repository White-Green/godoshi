use crate::auth::AuthState;
use crate::core::Config;
use askama::Template;
use axum::Router;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use serde::Deserialize;
use std::fmt::Display;
use tower_http::csrf::CsrfLayer;

mod admin;
mod notice;
mod participant;
mod review;
mod root;
mod template;
pub mod upload;

pub fn route<S>(state: S) -> Router<()>
where
    S: 'static + Send + Sync + Clone + Config,
{
    Router::new()
        .route("/", axum::routing::get(root::index))
        .merge(admin::route::<S>())
        .merge(review::route::<S>())
        .merge(participant::route::<S>())
        .layer(axum::middleware::from_fn(notice::middleware))
        .layer(axum::middleware::map_response(|mut response: Response| async move {
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
            response
        }))
        .layer(CsrfLayer::new())
        .with_state(state)
}

fn render(auth: &AuthState, pages: &[(&str, &str)], inner: impl Template) -> Response {
    Html(
        template::HtmlTemplate::new(auth, pages, inner)
            .render()
            .expect("Page template must render"),
    )
    .into_response()
}

fn storage_error(error: impl Display) -> (StatusCode, &'static str) {
    tracing::error!(%error, "Page data operation failed");
    (StatusCode::INTERNAL_SERVER_ERROR, "処理に失敗しました。時間をおいて再度お試しください。")
}

#[derive(serde::Deserialize)]
struct RunPath {
    run_id: crate::core::bucket::ResultKey,
}

#[derive(Deserialize)]
struct FilePath {
    run_id: crate::core::bucket::ResultKey,
    #[serde(deserialize_with = "file_key")]
    key: String,
}

fn file_key<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let key = String::deserialize(deserializer)?;
    if !crate::core::bucket::valid_key(&key) {
        return Err(serde::de::Error::custom("invalid file key"));
    }
    Ok(key)
}

fn bucket_error(error: crate::core::bucket::BucketError) -> (StatusCode, &'static str) {
    match error {
        crate::core::bucket::BucketError::InvalidKey => (StatusCode::BAD_REQUEST, "ファイル名または実行IDが不正です。"),
        crate::core::bucket::BucketError::InvalidFile => (StatusCode::BAD_REQUEST, "ファイルの一覧が不正です。"),
        crate::core::bucket::BucketError::TooManyFiles => (StatusCode::BAD_REQUEST, "ファイルは100個以下にしてください。"),
        crate::core::bucket::BucketError::Conflict => (StatusCode::CONFLICT, "ファイルの一覧が更新されています。ページを開き直してください。"),
        crate::core::bucket::BucketError::Read(_) => (StatusCode::BAD_REQUEST, "アップロードしたファイルを読み込めませんでした。"),
        crate::core::bucket::BucketError::Backend(error) => storage_error(error),
    }
}
