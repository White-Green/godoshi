use crate::core::Config;
use crate::core::operator::{CreateProjectError, OperatorStore};
use crate::core::project::{Project, ProjectId, ProjectName};
use crate::core::user::discord::{DiscordInitMemberError, DiscordUserStore};
use crate::core::user::{ProjectMember, ProjectUserStore, UserId, UserPermissionSet, UserStore, Username};
use access::AccessConfig;
use askama::Template;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::{Form, Router};
use serde::Deserialize;
use tower::ServiceBuilder;
use tower_http::csrf::CsrfLayer;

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
        .layer(
            ServiceBuilder::new()
                .layer(axum::middleware::map_response(access::response_headers))
                .layer(CsrfLayer::new())
                .layer(axum::middleware::from_fn_with_state(state.clone(), access::middleware::<S>))
                .layer(DefaultBodyLimit::max(8192)),
        )
        .with_state(state)
}

#[cfg(feature = "ui-preview")]
pub fn preview(state: crate::test_support::TestConfig) -> Router {
    // This runtime supplies fixed in-memory data and disables every write.
    Router::new()
        .route("/", axum::routing::get(index::<crate::test_support::TestConfig>))
        .route("/projects/{id}", axum::routing::get(project::<crate::test_support::TestConfig>))
        .with_state(state)
}

/// ```askama
/// <!DOCTYPE html>
/// <html lang="ja"><head>
/// <meta charset="utf-8" /><meta name="viewport" content="width=device-width, initial-scale=1" />
/// <title>{{ title }} — Godoshi Admin</title>
/// <link rel="stylesheet" href="/static/bootstrap.min.css" />
/// </head><body class="bg-body-tertiary">
/// <header class="text-bg-dark py-3"><div class="container d-flex flex-wrap align-items-baseline gap-3">
/// <a class="fs-5 fw-bold text-white text-decoration-none" href="/admin">Godoshi</a><span class="small">Admin</span>
/// </div></header>
/// <main id="main" class="container py-4">{{ inner|safe }}</main>
/// <script>
/// for (const form of document.querySelectorAll("form[data-confirm]")) {
///   form.addEventListener("submit", (event) => {
///     if (!window.confirm(form.dataset.confirm)) {
///       event.preventDefault();
///     }
///   });
/// }
/// </script>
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
/// <form action="/admin/projects" method="post" data-confirm="この名前でプロジェクトを作成しますか？">
/// <label class="form-label" for="project-name">プロジェクト名</label>
/// <input id="project-name" class="form-control mb-2" name="name" required pattern="[A-Za-z0-9_-]+" aria-describedby="project-name-help" />
/// <button class="btn btn-primary" type="submit">作成して管理者を設定</button>
/// </form></div></section></div>
/// </div>
/// ```
#[derive(Template)]
#[template(ext = "html", in_doc = true)]
struct IndexTemplate {
    projects: Vec<Project>,
}

async fn index<S: Config>(State(state): State<S>) -> Result<Response, Error>
where
    S::Projects: OperatorStore,
{
    let projects = state.projects().all_projects().await.map_err(storage_error)?;
    render("プロジェクト一覧", IndexTemplate { projects })
}

#[derive(Deserialize)]
struct CreateProject {
    name: String,
}

async fn create<S: AccessConfig>(State(state): State<S>, Form(form): Form<CreateProject>) -> Result<Response, Error>
where
    S::Projects: OperatorStore,
{
    let name = ProjectName::new(form.name.into())
        .filter(|name| !matches!(name.as_ref(), "admin" | "auth" | "upload"))
        .ok_or((
            StatusCode::BAD_REQUEST,
            "プロジェクト名は半角英数字・ハイフン・アンダースコアで入力してください。admin・auth・uploadは使用できません。",
        ))?;
    let project = state.projects().create_project(name).await.map_err(|error| match error {
        CreateProjectError::AlreadyExists => (StatusCode::CONFLICT, "このプロジェクト名はすでに使われています。"),
        CreateProjectError::Backend(error) => storage_error(error),
    })?;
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
/// {% for member in members %}
/// <form class="border-bottom py-3 d-flex flex-wrap justify-content-between align-items-center gap-3" action="/admin/projects/{{ project.id }}/administrators/{{ member.user_id() }}" method="post"
/// data-confirm="{% if member.is_admin() %}「{{ member.username() }}」の管理者権限を解除しますか？{% else %}「{{ member.username() }}」に管理者権限を付与しますか？{% endif %}">
/// <div class="text-break"><span class="fw-semibold">{{ member.username() }}</span>
/// {% if member.is_admin() %}<span class="badge text-bg-primary ms-2">管理者</span>{% endif %}</div>
/// {% if member.is_admin() %}
/// <button class="btn btn-outline-danger btn-sm" type="submit" name="admin" value="false">管理者権限を解除<span class="visually-hidden">：{{ member.username() }}</span></button>
/// {% else %}
/// <button class="btn btn-outline-primary btn-sm" type="submit" name="admin" value="true">管理者にする<span class="visually-hidden">：{{ member.username() }}</span></button>
/// {% endif %}
/// </form>
/// {% else %}<p class="text-body-secondary">参加者はまだいません</p>{% endfor %}
/// </div></section>
/// <section class="card"><div class="card-body">
/// <h2 class="h5 mb-3">管理者を追加</h2>
/// <form action="/admin/projects/{{ project.id }}/administrators" method="post" data-confirm="入力したDiscordユーザーを管理者として追加しますか？">
/// <label class="form-label" for="username">Discord ユーザー名</label>
/// <input id="username" class="form-control mb-2" name="username" required maxlength="32" aria-describedby="username-help" />
/// <button class="btn btn-primary" type="submit">管理者として追加</button>
/// </form></div></section>
/// ```
#[derive(Template)]
#[template(ext = "html", in_doc = true)]
struct ProjectTemplate {
    project: Project,
    members: Vec<ProjectMember>,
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

async fn project<S: Config>(State(state): State<S>, Path(id): Path<ProjectId>, Query(notice): Query<Notice>) -> Result<Response, Error>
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
            created: notice.created,
            saved: notice.saved,
        },
    )
}

#[derive(Deserialize)]
struct AddAdmin {
    username: String,
}

async fn add_admin<S: AccessConfig>(State(state): State<S>, Path(id): Path<ProjectId>, Form(form): Form<AddAdmin>) -> Result<Response, Error>
where
    S::Projects: OperatorStore,
{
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
}

async fn set_admin<S: AccessConfig>(
    State(state): State<S>,
    Path((id, user)): Path<(ProjectId, UserId)>,
    Form(form): Form<SetAdmin>,
) -> Result<Response, Error>
where
    S::Projects: OperatorStore,
{
    find_project(&state, id).await?;
    if state
        .projects()
        .set_project_admin(id, user, form.admin)
        .await
        .map_err(storage_error)?
        .is_not_found()
    {
        return Err((StatusCode::NOT_FOUND, "このプロジェクトの参加者が見つかりません。"));
    }
    Ok(Redirect::to(&format!("/admin/projects/{id}?saved=true")).into_response())
}
