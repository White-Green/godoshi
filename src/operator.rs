use crate::core::Config;
use crate::core::operator::OperatorStore;
use crate::core::project::{Project, ProjectId, ProjectName};
use crate::core::user::discord::{DiscordInitMemberError, DiscordUserStore};
use crate::core::user::{ProjectMember, ProjectUserStore, UserId, UserPermissionSet, UserStore, Username};
use access::{AccessConfig, CsrfToken};
use askama::Template;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::{Extension, Form, Router};
use serde::Deserialize;

pub mod access;

type Error = (StatusCode, &'static str);

pub fn route<S>(state: S) -> Router
where
    S: AccessConfig + Clone + 'static,
    S::Projects: OperatorStore,
{
    Router::new()
        .route("/", axum::routing::get(index::<S>))
        .route("/projects", axum::routing::post(create::<S>))
        .route("/projects/{id}", axum::routing::get(project::<S>))
        .route("/projects/{id}/administrators", axum::routing::post(add_admin::<S>))
        .route("/projects/{id}/administrators/{user}", axum::routing::post(set_admin::<S>))
        .fallback(async || StatusCode::NOT_FOUND)
        .layer(DefaultBodyLimit::max(8192))
        .layer(axum::middleware::from_fn_with_state(state.clone(), access::middleware::<S>))
        .with_state(state)
}

#[cfg(feature = "ui-preview")]
pub fn preview(state: crate::test_support::TestConfig) -> Router {
    // This runtime supplies fixed in-memory data and disables every write.
    Router::new()
        .route("/", axum::routing::get(index::<crate::test_support::TestConfig>))
        .route("/projects/{id}", axum::routing::get(project::<crate::test_support::TestConfig>))
        .layer(Extension(CsrfToken("read-only-preview".into())))
        .with_state(state)
}

/// ```askama
/// <!DOCTYPE html>
/// <html lang="ja"><head>
/// <meta charset="utf-8" /><meta name="viewport" content="width=device-width, initial-scale=1" />
/// <title>{{ title }} — Godoshi</title>
/// <link rel="stylesheet" href="/static/bootstrap.min.css" />
/// </head><body class="bg-body-tertiary">
/// <a class="visually-hidden-focusable d-block bg-white p-2" href="#main">本文へ移動</a>
/// <header class="text-bg-dark py-3"><div class="container d-flex flex-wrap align-items-baseline gap-3">
/// <a class="fs-5 fw-bold text-white text-decoration-none" href="/admin">Godoshi</a><span class="small">運営管理</span>
/// </div></header>
/// <main id="main" class="container py-4">{{ inner|safe }}</main>
/// </body></html>
/// ```
#[derive(Template)]
#[template(ext = "html", in_doc = true)]
struct Layout<T: Template> {
    title: &'static str,
    inner: T,
}

fn render(title: &'static str, inner: impl Template) -> Result<Response, Error> {
    Layout { title, inner }
        .render()
        .map(|html| Html(html).into_response())
        .map_err(storage_error)
}

fn storage_error(error: impl std::fmt::Display) -> Error {
    tracing::error!(%error, "Operator storage or rendering failed");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "処理に失敗しました。時間をおいてもう一度お試しください。",
    )
}

fn check_csrf(csrf: &CsrfToken, submitted: &str) -> Result<(), Error> {
    if csrf.matches(submitted) {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, "ページを再読み込みしてから、もう一度お試しください。"))
    }
}

/// ```askama
/// <h1 class="h2 fw-bold mb-4">プロジェクト一覧</h1>
/// <div class="row g-4">
/// <div class="col-lg-8"><section class="card" aria-label="プロジェクト一覧">
/// <ul class="list-group list-group-flush">
/// {% for project in projects %}
/// <li class="list-group-item d-flex flex-wrap justify-content-between align-items-center gap-3 p-3">
/// <div class="text-break fw-semibold">{{ project.name }}</div>
/// <a class="btn btn-outline-primary btn-sm" href="/admin/projects/{{ project.id }}">管理者を設定<span class="visually-hidden">：{{ project.name }}</span></a>
/// </li>
/// {% else %}<li class="list-group-item p-4 text-body-secondary">プロジェクトはまだありません。</li>{% endfor %}
/// </ul></section></div>
/// <div class="col-lg-4"><section class="card"><div class="card-body">
/// <h2 class="h5 mb-3">プロジェクトを作成</h2>
/// <form action="/admin/projects" method="post">
/// <input type="hidden" name="csrf" value="{{ csrf }}" />
/// <label class="form-label" for="project-name">プロジェクト名</label>
/// <input id="project-name" class="form-control" name="name" required pattern="[A-Za-z0-9_-]+" aria-describedby="project-name-help" />
/// <p id="project-name-help" class="form-text">URLに使う名前です。半角英数字・ハイフン・アンダースコアが使えます。admin・auth・uploadは使用できません。</p>
/// <button class="btn btn-primary" type="submit">作成して管理者を設定</button>
/// </form></div></section></div>
/// </div>
/// ```
#[derive(Template)]
#[template(ext = "html", in_doc = true)]
struct IndexTemplate {
    projects: Vec<Project>,
    csrf: String,
}

async fn index<S: Config>(State(state): State<S>, Extension(csrf): Extension<CsrfToken>) -> Result<Response, Error>
where
    S::Projects: OperatorStore,
{
    let projects = state.projects().all_projects().await.map_err(storage_error)?;
    render("プロジェクト一覧", IndexTemplate { projects, csrf: csrf.0 })
}

#[derive(Deserialize)]
struct CreateProject {
    name: String,
    csrf: String,
}

async fn create<S: AccessConfig>(
    State(state): State<S>,
    Extension(csrf): Extension<CsrfToken>,
    Form(form): Form<CreateProject>,
) -> Result<Response, Error>
where
    S::Projects: OperatorStore,
{
    check_csrf(&csrf, &form.csrf)?;
    let name = ProjectName::new(form.name.into())
        .filter(|name| !matches!(name.as_ref(), "admin" | "auth" | "upload"))
        .ok_or((
            StatusCode::BAD_REQUEST,
            "プロジェクト名は半角英数字・ハイフン・アンダースコアで入力してください。admin・auth・uploadは使用できません。",
        ))?;
    let project = state
        .projects()
        .create_project(name)
        .await
        .map_err(storage_error)?
        .ok_or((StatusCode::CONFLICT, "このプロジェクト名はすでに使われています。"))?;
    Ok(Redirect::to(&format!("/admin/projects/{}?created=true", project.id)).into_response())
}

/// ```askama
/// <nav aria-label="パンくずリスト"><ol class="breadcrumb">
/// <li class="breadcrumb-item"><a href="/admin">プロジェクト一覧</a></li><li class="breadcrumb-item active" aria-current="page">{{ project.name }}</li>
/// </ol></nav>
/// <h1 class="h2 fw-bold mb-3 text-break">{{ project.name }} の管理者設定</h1>
/// <p><a href="/{{ project.name }}/admin">プロジェクトの管理画面を開く</a><span class="text-body-secondary small">（Discordでログイン）</span></p>
/// {% if created %}<p class="alert alert-success" role="status">プロジェクトを作成しました。管理者を追加してください。</p>{% endif %}
/// {% if saved %}<p class="alert alert-success" role="status">管理者設定を保存しました。</p>{% endif %}
/// <section class="card mb-4"><div class="card-body">
/// <h2 class="h5 mb-3">参加者の管理者権限</h2>
/// <p class="text-body-secondary">寄稿者・レビュワーの権限はそのまま維持されます。</p>
/// {% for member in members %}
/// <form class="border-bottom py-3 d-flex flex-wrap justify-content-between align-items-center gap-3" action="/admin/projects/{{ project.id }}/administrators/{{ member.user_id() }}" method="post">
/// <input type="hidden" name="csrf" value="{{ csrf }}" />
/// <div class="text-break"><span class="fw-semibold">{{ member.username() }}</span>
/// {% if member.is_admin() %}<span class="badge text-bg-primary ms-2">管理者</span>{% endif %}</div>
/// {% if member.is_admin() %}
/// <button class="btn btn-outline-danger btn-sm" type="submit" name="admin" value="false">管理者権限を解除<span class="visually-hidden">：{{ member.username() }}</span></button>
/// {% else %}
/// <button class="btn btn-outline-primary btn-sm" type="submit" name="admin" value="true">管理者にする<span class="visually-hidden">：{{ member.username() }}</span></button>
/// {% endif %}
/// </form>
/// {% else %}<p class="text-body-secondary">参加者はまだいません。下のフォームから管理者を追加してください。</p>{% endfor %}
/// </div></section>
/// <section class="card"><div class="card-body">
/// <h2 class="h5 mb-3">管理者を追加</h2>
/// <form action="/admin/projects/{{ project.id }}/administrators" method="post">
/// <input type="hidden" name="csrf" value="{{ csrf }}" />
/// <label class="form-label" for="username">Discord ユーザー名</label>
/// <input id="username" class="form-control" name="username" required maxlength="32" aria-describedby="username-help" />
/// <p id="username-help" class="form-text">表示名ではなく、Discordのユーザー名を入力してください。登録済みの参加者には上の一覧から権限を割り当てます。</p>
/// <button class="btn btn-primary" type="submit">管理者として追加</button>
/// </form></div></section>
/// ```
#[derive(Template)]
#[template(ext = "html", in_doc = true)]
struct ProjectTemplate {
    project: Project,
    members: Vec<ProjectMember>,
    csrf: String,
    created: bool,
    saved: bool,
}

#[derive(Default, Deserialize)]
struct Notice {
    #[serde(default)]
    created: bool,
    #[serde(default)]
    saved: bool,
}

async fn find_project<S: Config>(state: &S, id: ProjectId) -> Result<Project, Error>
where
    S::Projects: OperatorStore,
{
    state
        .projects()
        .project_by_id(id)
        .await
        .map_err(storage_error)?
        .ok_or((StatusCode::NOT_FOUND, "プロジェクトが見つかりません。"))
}

async fn project<S: Config>(
    State(state): State<S>,
    Path(id): Path<ProjectId>,
    Extension(csrf): Extension<CsrfToken>,
    Query(notice): Query<Notice>,
) -> Result<Response, Error>
where
    S::Projects: OperatorStore,
{
    let project = find_project(&state, id).await?;
    let members = state.users().project(id).all_member().await.map_err(storage_error)?;
    render(
        "管理者設定",
        ProjectTemplate {
            project,
            members,
            csrf: csrf.0,
            created: notice.created,
            saved: notice.saved,
        },
    )
}

#[derive(Deserialize)]
struct AddAdmin {
    username: String,
    csrf: String,
}

async fn add_admin<S: AccessConfig>(
    State(state): State<S>,
    Path(id): Path<ProjectId>,
    Extension(csrf): Extension<CsrfToken>,
    Form(form): Form<AddAdmin>,
) -> Result<Response, Error>
where
    S::Projects: OperatorStore,
{
    check_csrf(&csrf, &form.csrf)?;
    find_project(&state, id).await?;
    let username = Username::new(form.username.into()).ok_or((StatusCode::BAD_REQUEST, "Discordユーザー名が正しくありません。"))?;
    state
        .users()
        .project(id)
        .init_member(username, UserPermissionSet::ADMIN)
        .await
        .map_err(|err| match err {
            DiscordInitMemberError::AlreadyMember => (StatusCode::CONFLICT, "このユーザーは参加済みです。一覧から管理者権限を設定してください。"),
            DiscordInitMemberError::DuplicatedUsername => (StatusCode::CONFLICT, "同名のDiscordユーザーが複数いるため追加できません。"),
            DiscordInitMemberError::Other(err) => storage_error(err),
        })?;
    Ok(Redirect::to(&format!("/admin/projects/{id}?saved=true")).into_response())
}

#[derive(Deserialize)]
struct SetAdmin {
    admin: bool,
    csrf: String,
}

async fn set_admin<S: AccessConfig>(
    State(state): State<S>,
    Path((id, user)): Path<(ProjectId, UserId)>,
    Extension(csrf): Extension<CsrfToken>,
    Form(form): Form<SetAdmin>,
) -> Result<Response, Error>
where
    S::Projects: OperatorStore,
{
    check_csrf(&csrf, &form.csrf)?;
    find_project(&state, id).await?;
    if !state.projects().set_project_admin(id, user, form.admin).await.map_err(storage_error)? {
        return Err((StatusCode::NOT_FOUND, "このプロジェクトの参加者が見つかりません。"));
    }
    Ok(Redirect::to(&format!("/admin/projects/{id}?saved=true")).into_response())
}

#[cfg(test)]
mod tests;
