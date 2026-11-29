use super::*;
use crate::operator::tests::{BASE_URL, TestState, request, router, token};
use serde_json::json;
use tower_service::Service;

#[test]
fn verifies_real_rsa_signatures_and_rejects_invalid_tokens() {
    futures::executor::block_on(async {
        let mut router = router(TestState::default());
        for overrides in [json!({}), json!({"aud":"operator-app"}), json!({"email":"OWNER@example.com"})] {
            let jwt = token(overrides, json!({}));
            let response = router.call(request("/~admin", &jwt).body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["cache-control"], "no-store");
        }
        let mut invalid = vec!["".to_owned(), "invalid".to_owned(), "a.b.c.d".to_owned()];
        for claims in [
            json!({"iss":"https://evil.cloudflareaccess.com"}),
            json!({"aud":["blog-app"]}),
            json!({"exp":1}),
            json!({"nbf":4_102_444_800_i64}),
            json!({"email":"other@example.com"}),
            json!({"email":null}),
        ] {
            invalid.push(token(claims, json!({})));
        }
        for header in [
            json!({"alg":"none"}),
            json!({"alg":"HS256"}),
            json!({"kid":"unknown"}),
            json!({"crit":["b64"]}),
        ] {
            invalid.push(token(json!({}), header));
        }
        let jwt = token(json!({}), json!({}));
        let (input, signature) = jwt.rsplit_once('.').unwrap();
        let mut bytes = URL_SAFE_NO_PAD.decode(signature).unwrap();
        bytes[0] ^= 1;
        invalid.push(format!("{input}.{}", URL_SAFE_NO_PAD.encode(bytes)));
        for jwt in invalid {
            let response = router.call(request("/~admin", &jwt).body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            assert_eq!(response.headers()["cache-control"], "no-store");
        }
    });
}

#[test]
fn fails_closed_for_missing_configuration_unavailable_keys_and_bad_key_metadata() {
    futures::executor::block_on(async {
        let jwt = token(json!({}), json!({}));
        let mut states = vec![
            TestState {
                settings: None,
                ..Default::default()
            },
            TestState {
                certs_fail: true,
                ..Default::default()
            },
        ];
        for (field, value) in [("kty", "EC"), ("alg", "HS256"), ("use", "enc"), ("n", "invalid")] {
            let mut state = TestState::default();
            state.certs["keys"][0][field] = json!(value);
            states.push(state);
        }
        for setting in ["email", "audience", "team_domain"] {
            let mut state = TestState::default();
            let config = state.settings.as_mut().unwrap();
            match setting {
                "email" => config.email.clear(),
                "audience" => config.audience.clear(),
                _ => config.team_domain = "https://evil.example".into(),
            }
            states.push(state);
        }
        for state in states {
            assert_eq!(
                router(state)
                    .call(request("/~admin", &jwt).body(Body::empty()).unwrap())
                    .await
                    .unwrap()
                    .status(),
                StatusCode::FORBIDDEN
            );
        }
    });
}

#[test]
fn rejects_email_only_authentication_duplicate_headers_and_email_mismatch() {
    futures::executor::block_on(async {
        let mut router = router(TestState::default());
        let jwt = token(json!({}), json!({}));
        for request in [
            Request::builder()
                .uri(format!("{BASE_URL}/~admin"))
                .header("cf-access-authenticated-user-email", "owner@example.com"),
            request("/~admin", &jwt).header("cf-access-authenticated-user-email", "other@example.com"),
            request("/~admin", &jwt).header(JWT_HEADER, &jwt),
        ] {
            assert_eq!(
                router.call(request.body(Body::empty()).unwrap()).await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
        }
    });
}

#[test]
fn rejects_alternate_hosts_and_cross_origin_or_originless_writes() {
    futures::executor::block_on(async {
        let state = TestState::default();
        let mut router = router(state.clone());
        let jwt = token(json!({}), json!({}));
        for url in [
            "https://preview.workers.dev/~admin",
            "https://godoshi.test.evil.example/~admin",
            "http://godoshi.test/~admin",
            "https://godoshi.test:444/~admin",
        ] {
            let req = Request::builder()
                .uri(url)
                .header(JWT_HEADER, &jwt)
                .header("x-forwarded-host", "godoshi.test")
                .body(Body::empty())
                .unwrap();
            assert_eq!(router.call(req).await.unwrap().status(), StatusCode::FORBIDDEN);
        }
        for origin in [
            None,
            Some("null"),
            Some("https://evil.example"),
            Some("https://godoshi.test.evil.example"),
            Some("https://godoshi.test/path"),
        ] {
            let mut req = request("/~admin/projects", &jwt).method("POST");
            if let Some(origin) = origin {
                req = req.header("origin", origin);
            }
            assert_eq!(
                router.call(req.body(Body::empty()).unwrap()).await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
        }
        let req = request("/~admin/projects", &jwt)
            .method("POST")
            .header("origin", BASE_URL)
            .header("sec-fetch-site", "cross-site");
        assert_eq!(
            router.call(req.body(Body::empty()).unwrap()).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        use crate::core::operator::OperatorStore;
        assert!(state.projects().all_projects().await.unwrap().is_empty());
    });
}
