use super::*;
use crate::core::Config;
use crate::http::HttpClient;
use crate::test_support::{MemoryBucket, MemoryDb, TestConfig, project as seed_project, project_member};
use axum::body::Body;
use axum::http::Request;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use tower_service::Service;

pub(super) const BASE_URL: &str = "https://godoshi.test";

#[derive(Clone)]
pub(super) struct TestState {
    pub config: TestConfig,
    pub settings: Option<access::AccessSettings>,
    pub certs: Value,
    pub certs_fail: bool,
}

impl Default for TestState {
    fn default() -> Self {
        Self {
            config: TestConfig::default(),
            settings: Some(access::AccessSettings {
                team_domain: "https://test.cloudflareaccess.com".into(),
                audience: "operator-app".into(),
                email: "owner@example.com".into(),
            }),
            certs: fixture()["jwks"].clone(),
            certs_fail: false,
        }
    }
}

impl Config for TestState {
    type Projects = MemoryDb;
    type Users = MemoryDb;
    type Bucket = MemoryBucket;
    type Builds = MemoryDb;
    type EnvironmentUploads = MemoryDb;
    fn base_url(&self) -> String {
        self.config.base_url()
    }
    fn projects(&self) -> MemoryDb {
        self.config.projects()
    }
    fn users(&self) -> MemoryDb {
        self.config.users()
    }
    fn bucket(&self) -> MemoryBucket {
        self.config.bucket()
    }
    fn builds(&self) -> MemoryDb {
        self.config.builds()
    }
    fn environment_uploads(&self) -> MemoryDb {
        self.config.environment_uploads()
    }
}

impl HttpClient for TestState {
    type Error = std::io::Error;
    async fn call(&self, request: Request<Vec<u8>>) -> Result<axum::http::Response<Vec<u8>>, Self::Error> {
        assert_eq!(request.uri(), "https://test.cloudflareaccess.com/cdn-cgi/access/certs");
        if self.certs_fail {
            return Err(std::io::Error::other("offline"));
        }
        Ok(axum::http::Response::new(serde_json::to_vec(&self.certs).unwrap()))
    }
}
impl AccessConfig for TestState {
    fn access_settings(&self) -> Option<access::AccessSettings> {
        self.settings.clone()
    }
}

pub(super) fn fixture() -> Value {
    serde_json::from_str(include_str!("../../tests/fixtures/access-test-vectors.json")).unwrap()
}

pub(super) fn token(claim_overrides: Value, header_overrides: Value) -> String {
    let mut claims =
        json!({"iss":"https://test.cloudflareaccess.com", "aud":["operator-app"], "email":"owner@example.com", "exp":4_102_444_800_i64, "nbf":1});
    for (name, value) in claim_overrides.as_object().unwrap() {
        claims[name] = value.clone();
    }
    let mut header = json!({"alg":"RS256", "kid":"godoshi-test"});
    for (name, value) in header_overrides.as_object().unwrap() {
        header[name] = value.clone();
    }
    fixture()["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .find(|token| {
            let parts: Vec<_> = token.split('.').collect();
            let decode = |part: &str| serde_json::from_slice::<Value>(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap();
            decode(parts[0]) == header && decode(parts[1]) == claims
        })
        .expect("generate the requested public test vector first")
        .to_owned()
}

pub(super) fn router(state: TestState) -> Router {
    // Use the same nesting and project middleware as production to check the route boundary.
    let projects = Router::new()
        .route(
            "/",
            axum::routing::get(async |Extension(project): Extension<Project>| project.name.to_string()),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.config.clone(),
            crate::project::middleware::<TestConfig>,
        ));
    Router::new().nest_service("/admin", route(state)).nest_service("/{project}", projects)
}

pub(super) fn request(path: &str, jwt: &str) -> axum::http::request::Builder {
    Request::builder().uri(format!("{BASE_URL}{path}")).header(access::JWT_HEADER, jwt)
}

async fn html(response: Response) -> String {
    String::from_utf8(axum::body::to_bytes(response.into_body(), 1_000_000).await.unwrap().to_vec()).unwrap()
}

async fn csrf(router: &mut Router, jwt: &str) -> String {
    let response = router.call(request("/admin", jwt).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = html(response).await;
    html.split("name=\"csrf\" value=\"").nth(1).unwrap().split('"').next().unwrap().into()
}

async fn post(router: &mut Router, path: &str, jwt: &str, form: String) -> Response {
    router
        .call(
            request(path, jwt)
                .method("POST")
                .header("origin", BASE_URL)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(form))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[test]
fn creates_projects_and_bootstraps_administrators_without_discord_login() {
    futures::executor::block_on(async {
        let state = TestState::default();
        let db = state.projects();
        let mut router = router(state.clone());
        let jwt = token(json!({}), json!({}));
        let csrf = csrf(&mut router, &jwt).await;
        let response = post(&mut router, "/admin/projects", &jwt, format!("name=demo&csrf={csrf}")).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let created = db.all_projects().await.unwrap().remove(0);
        assert_eq!(created.name.as_ref(), "demo");
        assert_eq!(response.headers()["location"], format!("/admin/projects/{}?created=true", created.id));
        assert_eq!(
            post(&mut router, "/admin/projects", &jwt, format!("name=demo&csrf={csrf}"))
                .await
                .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(db.all_projects().await.unwrap().len(), 1);
        let path = format!("/admin/projects/{}/administrators", created.id);
        assert_eq!(
            post(&mut router, &path, &jwt, format!("username=owner&csrf={csrf}")).await.status(),
            StatusCode::SEE_OTHER
        );
        let members = state.users().project(created.id).all_member().await.unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].permissions(), UserPermissionSet::ADMIN);
        assert_eq!(
            post(&mut router, &path, &jwt, format!("username=owner&csrf={csrf}")).await.status(),
            StatusCode::CONFLICT
        );
        let page = router
            .call(request(&format!("/admin/projects/{}", created.id), &jwt).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        assert!(html(page).await.contains("owner"));
        let existing_project = router.call(request("/demo/", "").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(existing_project.status(), StatusCode::OK);
        assert_eq!(html(existing_project).await, "demo");
    });
}

#[test]
fn grants_and_revokes_only_the_admin_bit_in_the_selected_project() {
    futures::executor::block_on(async {
        let state = TestState::default();
        for id in [1, 2] {
            seed_project::insert(
                &state.config.db(),
                seed_project::TestProject {
                    id,
                    name: format!("project{id}").into(),
                },
            )
            .await;
            project_member::insert(
                &state.config.db(),
                project_member::TestProjectMember {
                    project_id: id,
                    user_id: 10,
                    username: "author".into(),
                    permission_set: 6,
                },
            )
            .await;
        }
        let mut router = router(state.clone());
        let jwt = token(json!({}), json!({}));
        let csrf = csrf(&mut router, &jwt).await;
        for (admin, permissions) in [(true, 7), (true, 7), (false, 6)] {
            assert_eq!(
                post(
                    &mut router,
                    "/admin/projects/1/administrators/10",
                    &jwt,
                    format!("admin={admin}&csrf={csrf}")
                )
                .await
                .status(),
                StatusCode::SEE_OTHER
            );
            for (id, expected) in [(1, permissions), (2, 6)] {
                assert_eq!(
                    state
                        .users()
                        .project(ProjectId::new(id))
                        .find_member(UserId::new(10))
                        .await
                        .unwrap()
                        .unwrap()
                        .permissions()
                        .bits(),
                    expected
                );
            }
        }
        assert_eq!(
            post(
                &mut router,
                "/admin/projects/1/administrators/11",
                &jwt,
                format!("admin=true&csrf={csrf}")
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
    });
}

#[test]
fn rejects_invalid_names_missing_targets_and_unbound_forms_without_writes() {
    futures::executor::block_on(async {
        let state = TestState::default();
        let db = state.projects();
        let mut router = router(state);
        let jwt = token(json!({}), json!({}));
        let csrf = csrf(&mut router, &jwt).await;
        for name in [
            "",
            "admin",
            "%61dmin",
            "auth",
            "upload",
            "%7Eadmin",
            "%252F",
            "a%2Fb",
            "a+b",
            "%3Cscript%3E",
        ] {
            assert_eq!(
                post(&mut router, "/admin/projects", &jwt, format!("name={name}&csrf={csrf}"))
                    .await
                    .status(),
                StatusCode::BAD_REQUEST,
                "{name}"
            );
        }
        for submitted in ["", "forged"] {
            assert_eq!(
                post(&mut router, "/admin/projects", &jwt, format!("name=valid&csrf={submitted}"))
                    .await
                    .status(),
                StatusCode::FORBIDDEN
            );
        }
        let other_session = token(json!({"exp":4_102_444_801_i64}), json!({}));
        assert_eq!(
            post(&mut router, "/admin/projects", &other_session, format!("name=valid&csrf={csrf}"))
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post(
                &mut router,
                "/admin/projects/999/administrators",
                &jwt,
                format!("username=owner&csrf={csrf}")
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            post(&mut router, "/admin/projects", &jwt, format!("name={}&csrf={csrf}", "a".repeat(8192)))
                .await
                .status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert!(db.all_projects().await.unwrap().is_empty());
    });
}

#[test]
fn route_variants_never_bypass_access_and_get_never_mutates() {
    futures::executor::block_on(async {
        let state = TestState::default();
        let db = state.projects();
        let mut router = router(state);
        for path in [
            "/admin",
            "/admin/",
            "/admin/projects",
            "/admin/projects/1",
            "/admin/no-such-route",
            "/admin//projects",
            "/admin/../projects",
            "/%61dmin",
            "/a%64min/projects",
            "/%2561dmin",
            "/%61dmin%2Fprojects",
            "/./admin",
        ] {
            let response = router.call(request(path, "").body(Body::empty()).unwrap()).await.unwrap();
            assert!(!response.status().is_success(), "{path}: {}", response.status());
        }
        let jwt = token(json!({}), json!({}));
        for path in ["/~admin", "/~admin/", "/~admin/projects", "/%7Eadmin"] {
            let response = router.call(request(path, &jwt).body(Body::empty()).unwrap()).await.unwrap();
            assert!(response.status().is_client_error(), "old route {path}: {}", response.status());
        }
        for path in ["/admin", "/admin/"] {
            assert_eq!(
                router.call(request(path, &jwt).body(Body::empty()).unwrap()).await.unwrap().status(),
                StatusCode::OK
            );
        }
        for path in ["/admin/projects", "/admin/projects/1/administrators"] {
            assert_eq!(
                router.call(request(path, &jwt).body(Body::empty()).unwrap()).await.unwrap().status(),
                StatusCode::METHOD_NOT_ALLOWED
            );
        }
        assert!(db.all_projects().await.unwrap().is_empty());
    });
}

#[test]
fn admin_namespace_cannot_expose_a_legacy_project_even_when_encoded() {
    futures::executor::block_on(async {
        let state = TestState::default();
        seed_project::insert(&state.config.db(), seed_project::TestProject { id: 1, name: "admin".into() }).await;
        let mut router = router(state);
        for path in ["/admin", "/admin/", "/admin/admin"] {
            assert_eq!(
                router.call(request(path, "").body(Body::empty()).unwrap()).await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
        }
        let jwt = token(json!({}), json!({}));
        let page = router.call(request("/admin", &jwt).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        assert!(html(page).await.contains("プロジェクト一覧"));
        for path in ["/%61dmin/", "/a%64min/", "/%61%64%6d%69%6e/"] {
            for auth in ["", jwt.as_str()] {
                assert_eq!(
                    router.call(request(path, auth).body(Body::empty()).unwrap()).await.unwrap().status(),
                    StatusCode::NOT_FOUND
                );
            }
        }
    });
}
