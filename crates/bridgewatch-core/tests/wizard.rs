// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! The setup wizard's steps, against a scripted transport and a fake keyring.
//!
//! Nothing here touches a network, a real credential store or a file: the
//! transport answers by path, the keyring probe is a fake that can only say
//! "exists" or "does not", and `build_config` returns text.

mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bridgewatch_core::client::http::{HttpRequest, HttpResponse, Transport};
use bridgewatch_core::client::{
    ClientError, FixtureTransport, GitHubClient, GitLabClient, RequestRing,
};
use bridgewatch_core::config::{self, Account, ProjectRef, Provider, Role, TokenSource};
use bridgewatch_core::model::{Job, User};
use bridgewatch_core::token::Secret;
use bridgewatch_core::wizard::{
    self, CliTokenDetection, KeyringProbe, MarkerScope, NotifyAnswers, ProjectListing, TokenKind,
    WizardAnswers, WizardError, WizardStep,
};

const TOKEN: &str = "glpat-WIZARDSECRET";

// ---------------------------------------------------------------------------
// A transport that answers by path
// ---------------------------------------------------------------------------

/// Answers each request from the first route whose key the path starts with.
/// A route may hold several pages; each request to it takes the next one and
/// the last repeats. Unrouted paths are 404.
/// One scripted answer: status, body, `x-next-page`.
type Page = (u16, String, Option<String>);

#[derive(Debug, Default)]
struct Routed {
    routes: Mutex<Vec<(String, Vec<Page>)>>,
    seen: Mutex<Vec<String>>,
    counts: Mutex<HashMap<String, usize>>,
    /// `X-OAuth-Scopes`, which is the ONLY thing GitHub says about a token and
    /// which a fine-grained token does not get at all. `None` is that case.
    oauth_scopes: Mutex<Option<String>>,
}

impl Routed {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
    fn route(self: &Arc<Self>, prefix: &str, status: u16, body: &str) -> Arc<Self> {
        self.pages(prefix, vec![(status, body, None)])
    }
    fn pages(self: &Arc<Self>, prefix: &str, pages: Vec<(u16, &str, Option<&str>)>) -> Arc<Self> {
        self.routes.lock().unwrap().push((
            prefix.to_string(),
            pages
                .into_iter()
                .map(|(s, b, n)| (s, b.to_string(), n.map(str::to_string)))
                .collect(),
        ));
        self.clone()
    }
    fn oauth_scopes(self: &Arc<Self>, raw: &str) -> Arc<Self> {
        *self.oauth_scopes.lock().unwrap() = Some(raw.to_string());
        self.clone()
    }
    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl Transport for Routed {
    async fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ClientError> {
        self.seen.lock().unwrap().push(request.path.clone());
        let routes = self.routes.lock().unwrap();
        let hit = routes
            .iter()
            .find(|(prefix, _)| request.path.starts_with(prefix.as_str()));
        let (status, body, next_page) = match hit {
            None => (404, "{\"message\":\"404 Not Found\"}".to_string(), None),
            Some((prefix, pages)) => {
                let mut counts = self.counts.lock().unwrap();
                let n = counts.entry(prefix.clone()).or_insert(0);
                let page = pages[(*n).min(pages.len() - 1)].clone();
                *n += 1;
                page
            }
        };
        Ok(HttpResponse {
            status,
            body,
            next_page,
            ratelimit_remaining: None,
            ratelimit_reset: None,
            retry_after: None,
            etag: None,
            link: None,
            oauth_scopes: self.oauth_scopes.lock().unwrap().clone(),
            token_expiration: None,
            location: None,
            truncated: false,
        })
    }
}

fn client(transport: Arc<dyn Transport>) -> GitLabClient {
    GitLabClient::new(
        &Account::default(),
        &Secret::new(TOKEN),
        transport,
        RequestRing::new(20),
    )
}

/// ⛔ `Account::for_provider`, not `Account::default()`: the plain default is a
/// GitHub account pointed at gitlab.com with `/api/v4` and `PRIVATE-TOKEN`, and
/// the paths this scripted transport is routed on would then be GitLab's.
fn gh_client(transport: Arc<dyn Transport>) -> GitHubClient {
    GitHubClient::new(
        &Account::for_provider(Provider::Github),
        &Secret::new(GH_TOKEN),
        transport,
        RequestRing::new(20),
    )
}

const PERSONAL_USER: &str =
    r#"{"id":1,"username":"sean","name":"Sean","bot":false,"email":"x@example.invalid"}"#;
const READ_API_TOKEN: &str = r#"{"id":9,"name":"bridgewatch","scopes":["read_api"],"expires_at":"2027-01-01","active":true}"#;

/// Invented, and shaped like a classic GitHub token only so the refusal tests
/// can prove it never reaches a message. Nothing reads a real credential here.
const GH_TOKEN: &str = "ghp_WIZARDSECRET";
const GH_USER: &str = r#"{"id":11,"login":"octo","name":"Octo Cat","type":"User"}"#;

// ---------------------------------------------------------------------------
// test_connection
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_personal_token_names_its_user_and_has_nothing_to_warn_about() {
    let t = Routed::new().route("/user", 200, PERSONAL_USER).route(
        "/personal_access_tokens/self",
        200,
        READ_API_TOKEN,
    );
    let id = wizard::test_connection(&client(t.clone()), Provider::Gitlab)
        .await
        .unwrap();

    assert_eq!(id.username, "sean");
    assert_eq!(id.name.as_deref(), Some("Sean"));
    assert!(!id.bot);
    assert_eq!(id.token, TokenKind::Personal);
    assert_eq!(id.scopes, ["read_api"]);
    assert_eq!(id.expires_at.as_deref(), Some("2027-01-01"));
    assert!(id.warnings.is_empty(), "{:?}", id.warnings);
    assert_eq!(t.seen(), ["/user", "/personal_access_tokens/self"]);
}

/// A project access token authenticates as `project_<id>_bot_<hex>`. The
/// wizard names the kind, reads the project id out of the name, and warns that
/// the project list is not available.
#[tokio::test]
async fn a_project_token_is_named_and_warned_about() {
    let t = Routed::new()
        .route(
            "/user",
            200,
            r#"{"id":5,"username":"project_12345678_bot_3f2a","name":"bridgewatch","bot":true}"#,
        )
        .route("/personal_access_tokens/self", 200, READ_API_TOKEN);
    let id = wizard::test_connection(&client(t), Provider::Gitlab)
        .await
        .unwrap();

    assert!(id.bot);
    assert_eq!(
        id.token,
        TokenKind::Project {
            project_id: Some(12345678)
        }
    );
    assert_eq!(id.warnings.len(), 1, "{:?}", id.warnings);
    assert!(
        id.warnings[0].contains("project access token") && id.warnings[0].contains("12345678"),
        "{}",
        id.warnings[0]
    );
}

#[test]
fn token_kinds_are_read_from_the_bot_user_name() {
    let user = |name: &str, bot: bool| User {
        id: 1,
        username: name.into(),
        name: None,
        bot,
    };
    use wizard::classify_token;
    assert_eq!(
        classify_token(&user("group_77_bot_ab12", true), true),
        TokenKind::Group { group_id: Some(77) }
    );
    assert_eq!(
        classify_token(&user("project_12_bot", true), true),
        TokenKind::Project {
            project_id: Some(12)
        }
    );
    assert_eq!(
        classify_token(&user("service_account_group_1_abc", true), true),
        TokenKind::ServiceAccount
    );
    // A human named project_1_botany is not a bot: the flag decides.
    assert_eq!(
        classify_token(&user("project_1_botany", false), true),
        TokenKind::Personal
    );
    assert_eq!(
        classify_token(&user("sean", false), false),
        TokenKind::Unknown,
        "an OAuth or job token: /personal_access_tokens/self did not know it"
    );
}

/// A token without `read_api` loads `/user` fine and then 403s every pipeline
/// request, so the wizard says so before the user finishes.
#[tokio::test]
async fn a_token_without_read_api_is_warned_about() {
    let t = Routed::new().route("/user", 200, PERSONAL_USER).route(
        "/personal_access_tokens/self",
        200,
        r#"{"id":9,"scopes":["read_user"],"active":true}"#,
    );
    let id = wizard::test_connection(&client(t), Provider::Gitlab)
        .await
        .unwrap();
    assert_eq!(id.warnings.len(), 1);
    assert!(id.warnings[0].contains("read_api"), "{}", id.warnings[0]);
}

/// `/personal_access_tokens/self` is best effort: an instance without it still
/// answers who the user is.
#[tokio::test]
async fn an_instance_without_the_token_endpoint_still_connects() {
    let t = Routed::new().route("/user", 200, PERSONAL_USER);
    let id = wizard::test_connection(&client(t), Provider::Gitlab)
        .await
        .unwrap();
    assert_eq!(id.token, TokenKind::Unknown);
    assert!(id.scopes.is_empty());
    assert!(
        id.warnings.is_empty(),
        "no scope warning without scopes to read"
    );
}

/// 401 and 403 are the token's fault and say so; neither message carries the
/// token.
#[tokio::test]
async fn a_refused_token_is_an_unauthorized_error_without_the_token_in_it() {
    for status in [401u16, 403] {
        let t = Routed::new().route("/user", status, "{\"message\":\"401 Unauthorized\"}");
        let err = wizard::test_connection(&client(t), Provider::Gitlab)
            .await
            .unwrap_err();
        assert!(
            matches!(err, WizardError::Unauthorized { status: s, .. } if s == status),
            "{err:?}"
        );
        let text = format!("{err} {err:?}");
        assert!(text.contains("read_api"), "{text}");
        assert!(!text.contains(TOKEN), "{text}");
    }
}

// ---------------------------------------------------------------------------
// list_projects
// ---------------------------------------------------------------------------

#[tokio::test]
async fn projects_are_listed_across_pages_with_the_search_encoded() {
    let t = Routed::new().pages(
        "/projects?",
        vec![
            (
                200,
                r#"[{"id":1,"path_with_namespace":"g/a","name":"a","default_branch":"main"}]"#,
                Some("2"),
            ),
            (
                200,
                r#"[{"id":2,"path_with_namespace":"g/b","default_branch":null}]"#,
                None,
            ),
        ],
    );
    let listing = wizard::list_projects(
        &client(t.clone()),
        Provider::Gitlab,
        &TokenKind::Personal,
        Some("my app"),
    )
    .await
    .unwrap();
    let ProjectListing::Projects {
        projects,
        truncated,
    } = listing
    else {
        panic!("expected projects, got {listing:?}");
    };
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0].path, "g/a");
    assert_eq!(projects[1].default_branch, None, "an empty repository");
    assert!(!truncated);

    let seen = t.seen();
    assert_eq!(seen.len(), 2);
    assert!(seen[0].contains("membership=true"), "{}", seen[0]);
    assert!(seen[0].contains("search=my%20app"), "{}", seen[0]);
    assert!(
        seen[0].contains("page=1") && seen[1].contains("page=2"),
        "{seen:?}"
    );
}

/// A member of a large group can see thousands of projects; the picker stops
/// after a few pages and says there are more.
#[tokio::test]
async fn a_long_project_list_is_capped_and_says_so() {
    let t = Routed::new().pages(
        "/projects?",
        vec![
            (200, r#"[{"id":1,"path_with_namespace":"g/a"}]"#, Some("2")),
            (200, r#"[{"id":2,"path_with_namespace":"g/b"}]"#, Some("3")),
            (200, r#"[{"id":3,"path_with_namespace":"g/c"}]"#, Some("4")),
            (200, r#"[{"id":4,"path_with_namespace":"g/d"}]"#, Some("5")),
        ],
    );
    let listing = wizard::list_projects(
        &client(t.clone()),
        Provider::Gitlab,
        &TokenKind::Personal,
        None,
    )
    .await
    .unwrap();
    let ProjectListing::Projects {
        projects,
        truncated,
    } = listing
    else {
        panic!()
    };
    assert_eq!(t.seen().len(), wizard::PROJECT_PAGES as usize);
    assert_eq!(projects.len(), 3);
    assert!(truncated);
    assert!(!t.seen()[0].contains("search="), "no search, no parameter");
}

/// A project token is not asked at all: the answer is "type it", with the
/// token's own project pre-filled.
#[tokio::test]
async fn a_project_token_gets_type_an_id_or_path_without_a_request() {
    let t = Routed::new();
    let listing = wizard::list_projects(
        &client(t.clone()),
        Provider::Gitlab,
        &TokenKind::Project {
            project_id: Some(12345678),
        },
        None,
    )
    .await
    .unwrap();
    let ProjectListing::TypeIdOrPath { reason, suggestion } = listing else {
        panic!("expected TypeIdOrPath, got {listing:?}");
    };
    assert_eq!(suggestion, Some(12345678));
    assert!(reason.contains("Type the project id or path"), "{reason}");
    assert!(t.seen().is_empty(), "nothing was sent");
}

/// A token that may not list projects (403, or 404 on a locked-down
/// instance) still gets somewhere: typing works. A 401 is a real error.
#[tokio::test]
async fn a_refused_listing_falls_back_to_typing_and_a_401_does_not() {
    for status in [403u16, 404] {
        let t = Routed::new().route("/projects?", status, "{}");
        let listing =
            wizard::list_projects(&client(t), Provider::Gitlab, &TokenKind::Personal, None)
                .await
                .unwrap();
        assert!(
            matches!(
                listing,
                ProjectListing::TypeIdOrPath {
                    suggestion: None,
                    ..
                }
            ),
            "{status}: {listing:?}"
        );
    }
    let t = Routed::new().route("/projects?", 401, "{}");
    let err = wizard::list_projects(&client(t), Provider::Gitlab, &TokenKind::Personal, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, WizardError::Unauthorized { status: 401, .. }),
        "{err:?}"
    );
}

/// ⛔ The "type it" sentence names what the provider takes. GitHub has no
/// repository id a watch can use, so it asks for owner/repo; GitLab's two
/// sentences are pinned whole, because they are what its users already read.
#[tokio::test]
async fn the_type_it_hint_names_what_each_provider_takes() {
    let t = Routed::new().route("/projects?", 403, "{}");
    let ProjectListing::TypeIdOrPath { reason, .. } =
        wizard::list_projects(&client(t), Provider::Gitlab, &TokenKind::Personal, None)
            .await
            .unwrap()
    else {
        panic!()
    };
    assert_eq!(
        reason,
        "This token is not allowed to list projects. Type the project id or path."
    );
    let ProjectListing::TypeIdOrPath { reason, .. } = wizard::list_projects(
        &client(Routed::new()),
        Provider::Gitlab,
        &TokenKind::Project { project_id: None },
        None,
    )
    .await
    .unwrap() else {
        panic!()
    };
    assert_eq!(
        reason,
        "A project access token can read only its own project, so there is no list to \
         pick from. Type the project id or path."
    );

    for status in [403u16, 404] {
        let t = Routed::new().route("/user/repos?", status, "{}");
        let listing =
            wizard::list_projects(&gh_client(t), Provider::Github, &TokenKind::Personal, None)
                .await
                .unwrap();
        let ProjectListing::TypeIdOrPath { reason, suggestion } = listing else {
            panic!("{status}: {listing:?}")
        };
        assert_eq!(
            reason,
            "This token is not allowed to list repositories. Type the repository as owner/repo."
        );
        assert_eq!(suggestion, None);
        assert!(!reason.contains("id"), "GitHub refuses an id: {reason}");
    }
}

// ---------------------------------------------------------------------------
// resolve_project
// ---------------------------------------------------------------------------

#[test]
fn what_people_type_for_a_project_is_understood() {
    let p = |s: &str| wizard::parse_project_input(s, Provider::Gitlab, "https://gitlab.com");
    assert_eq!(p(" 12345678 ").unwrap(), ProjectRef::Id(12345678));
    for typed in [
        "acme-corp/monorepo",
        "https://gitlab.com/acme-corp/monorepo",
        "https://gitlab.com/acme-corp/monorepo.git",
        "https://gitlab.com/acme-corp/monorepo/",
        "https://gitlab.com/acme-corp/monorepo/-/pipelines/1",
        "/acme-corp/monorepo/",
    ] {
        assert_eq!(
            p(typed).unwrap(),
            ProjectRef::Path("acme-corp/monorepo".into()),
            "{typed}"
        );
    }
    for bad in [
        "",
        "   ",
        "justaname",
        "a//b",
        "https://gitlab.com/",
        "a b/c",
    ] {
        let err = p(bad).unwrap_err();
        let WizardError::Input(issue) = err else {
            panic!("{bad:?}: {err:?}")
        };
        assert_eq!(issue.step, WizardStep::Project, "{bad:?}");
    }
}

/// A GitLab served under a path: the prefix is the instance's, not the group's.
#[test]
fn a_url_under_the_base_url_s_path_loses_that_path() {
    let base = "https://gitlab.example.com/gitlab";
    let p = |s: &str, base: &str| wizard::parse_project_input(s, Provider::Gitlab, base).unwrap();
    let app = ProjectRef::Path("acme/app".into());
    for typed in [
        "https://gitlab.example.com/gitlab/acme/app",
        "https://gitlab.example.com/gitlab/acme/app.git",
        "https://gitlab.example.com/gitlab/acme/app/",
        "https://gitlab.example.com/gitlab/acme/app/-/pipelines/1",
        "https://gitlab.example.com/gitlab/acme/app?ref=main#readme",
        " https://gitlab.example.com/gitlab/acme/app ",
        "acme/app",
    ] {
        assert_eq!(p(typed, base), app, "{typed}");
        assert_eq!(
            p(typed, "https://gitlab.example.com/gitlab/"),
            app,
            "{typed}"
        );
    }
    // Not below that path, or on another host: nothing is taken off.
    for (typed, path) in [
        ("gitlab/acme/app", "gitlab/acme/app"),
        (
            "https://gitlab.example.com/gitlab-org/app",
            "gitlab-org/app",
        ),
        (
            "https://elsewhere.example.com/gitlab/acme/app",
            "gitlab/acme/app",
        ),
    ] {
        assert_eq!(p(typed, base), ProjectRef::Path(path.into()), "{typed}");
    }
    // A URL with no path names no project, whatever its query or fragment holds.
    for (typed, provider, base) in [
        (
            "https://gitlab.com?next=/acme/app",
            Provider::Gitlab,
            "https://gitlab.com",
        ),
        (
            "https://gitlab.com#/acme/app",
            Provider::Gitlab,
            "https://gitlab.com",
        ),
        (
            "https://github.com?next=/acme/app",
            Provider::Github,
            "https://api.github.com",
        ),
    ] {
        assert!(
            wizard::parse_project_input(typed, provider, base).is_err(),
            "{typed}"
        );
    }
    // The instance's own page names no project.
    assert!(wizard::parse_project_input(base, Provider::Gitlab, base).is_err());
}

#[tokio::test]
async fn a_pasted_url_under_a_path_prefix_asks_for_the_project_itself() {
    let t = Routed::new().route(
        "/projects/acme%2Fapp",
        200,
        r#"{"id":7,"path_with_namespace":"acme/app","name":"app","default_branch":"main",
            "web_url":"https://gitlab.example.com/gitlab/acme/app"}"#,
    );
    let resolved = wizard::resolve_project(
        &client(t.clone()),
        Provider::Gitlab,
        "https://gitlab.example.com/gitlab",
        "https://gitlab.example.com/gitlab/acme/app",
    )
    .await
    .unwrap();
    assert_eq!(resolved.project, ProjectRef::Id(7));
    assert_eq!(t.seen(), ["/projects/acme%2Fapp"]);
}

#[tokio::test]
async fn a_typed_path_resolves_to_id_path_and_default_branch() {
    let t = Routed::new().route(
        "/projects/g%2Fsub%2Fapp",
        200,
        r#"{"id":42,"path_with_namespace":"g/sub/app","name":"app","default_branch":"trunk",
            "web_url":"https://gitlab.com/g/sub/app"}"#,
    );
    let resolved = wizard::resolve_project(
        &client(t.clone()),
        Provider::Gitlab,
        "https://gitlab.com",
        "https://gitlab.com/g/sub/app.git",
    )
    .await
    .unwrap();
    assert_eq!(resolved.id, 42);
    assert_eq!(resolved.path, "g/sub/app");
    assert_eq!(
        resolved.project,
        ProjectRef::Id(42),
        "GitLab still writes the id, which survives a rename"
    );
    assert_eq!(resolved.default_branch.as_deref(), Some("trunk"));
    assert_eq!(t.seen(), ["/projects/g%2Fsub%2Fapp"]);
}

#[tokio::test]
async fn an_unknown_project_is_not_found_by_name() {
    let err = wizard::resolve_project(
        &client(Routed::new()),
        Provider::Gitlab,
        "https://gitlab.com",
        "123",
    )
    .await
    .unwrap_err();
    let WizardError::NotFound { what } = &err else {
        panic!("{err:?}")
    };
    assert!(what.contains("123"), "{what}");
    assert!(err.to_string().contains("cannot see it"), "{err}");
}

// ---------------------------------------------------------------------------
// suggest_deploy_markers
// ---------------------------------------------------------------------------

fn job(name: &str, stage: &str, status: &str) -> Job {
    serde_json::from_value(serde_json::json!({
        "id": 1, "name": name, "stage": stage, "status": status
    }))
    .unwrap()
}

#[test]
fn deploy_like_names_and_stages_rank_first_and_the_rest_are_dropped() {
    let parent = vec![
        job("build", "build", "success"),
        job("release:notes", "post", "success"),
        job("trigger:website", "deploy", "success"),
    ];
    let child = vec![
        job("deploy:origins", "deploy", "success"),
        job("deploy:production", "deploy", "success"),
        job("verify:web_test", "verify", "success"),
        job("deploy:canary", "deploy", "manual"),
        job("cdn_purge", "deploy", "success"),
    ];
    let ranked = wizard::rank_deploy_markers(&[
        MarkerScope {
            label: "parent",
            jobs: &parent,
        },
        MarkerScope {
            label: "trigger:website",
            jobs: &child,
        },
    ]);
    let names: Vec<&str> = ranked.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "deploy:production", // deploy name + stage + prod + succeeded = 9
            "deploy:origins",    // 8
            "deploy:canary",     // 7: never ran, so no success point
            "trigger:website",   // 4: deploy stage + succeeded
            "cdn_purge",         // 4, but in a later pipeline
            "release:notes",     // 3
        ]
    );
    assert!(!names.contains(&"build") && !names.contains(&"verify:web_test"));
    assert_eq!(ranked[1].pipeline, "trigger:website");
    assert!(ranked[0].reasons.iter().any(|r| r.contains("production")));
}

/// ⛔ A job that CHECKS a deploy is not a deploy. The wizard offered
/// `verify:origins_deploy_script` (a lint of the deploy script, in the verify
/// stage) as a marker on a real project, because "deploy" is one of its words;
/// accepted, it would have read every push as deployed the moment the lint
/// passed.
#[test]
fn a_verify_or_test_job_is_never_offered_as_a_deploy_marker_whatever_its_name_says() {
    let jobs = vec![
        job("verify:origins_deploy_script", "verify", "success"),
        job("test:deploy_helpers", "build", "success"),
        job("lint-deploy-manifests", "build", "success"),
        job("smoke_deploy", "build", "success"),
        job("check:rollout", "build", "success"),
        job("deploy:dry_run", "validate", "success"),
        job("deploy:config", "tests", "success"),
        job("deploy:origins", "deploy", "success"),
    ];
    let ranked = wizard::rank_deploy_markers(&[MarkerScope {
        label: "trigger:website",
        jobs: &jobs,
    }]);
    let names: Vec<&str> = ranked.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["deploy:origins"]);
}

#[test]
fn a_name_in_two_pipelines_is_offered_once_at_its_best() {
    let a = vec![job("deploy", "test", "failed")];
    let b = vec![job("deploy", "deploy", "success")];
    let ranked = wizard::rank_deploy_markers(&[
        MarkerScope {
            label: "parent",
            jobs: &a,
        },
        MarkerScope {
            label: "trigger:x",
            jobs: &b,
        },
    ]);
    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0].pipeline, "trigger:x");
}

/// Against the real ca41ab28 recording: the latest push pipeline is read,
/// every bridge is walked, and the deploy stage of the website child comes
/// out on top. `trigger:*` jobs are not jobs and are never offered.
#[tokio::test]
async fn suggestions_from_a_recorded_pipeline_walk_the_children() {
    let dir = support::fixtures_dir().join("ca41ab28-deployed-with-failure");
    let transport = Arc::new(FixtureTransport::load(&dir).unwrap());
    let got = wizard::suggest_deploy_markers(
        &client(transport.clone()),
        &ProjectRef::Id(12345678),
        "main",
        None,
    )
    .await
    .unwrap();

    assert_eq!(got.pipeline_id, Some(2857464986));
    assert!(got.unread_children.is_empty());
    let names: Vec<&str> = got.suggestions.iter().map(|s| s.name.as_str()).collect();
    for expected in ["deploy:origins", "deploy:marketing"] {
        assert!(names.contains(&expected), "{names:?}");
    }
    assert!(
        names.iter().all(|n| !n.starts_with("trigger:")),
        "{names:?}"
    );
    assert!(got.suggestions[0].score >= got.suggestions.last().unwrap().score);
    assert!(
        names.iter().position(|n| *n == "deploy:origins").unwrap()
            < names
                .iter()
                .position(|n| n.starts_with("verify"))
                .unwrap_or(usize::MAX),
    );
    let children = transport
        .seen()
        .iter()
        .filter(|p| p.contains("/jobs?") && !p.contains("2857464986"))
        .count();
    assert_eq!(
        children,
        4,
        "one request per child: {:#?}",
        transport.seen()
    );
}

/// The newest push pipeline is used even when an hourly schedule is newer,
/// and a child the token cannot read is reported rather than failing the step.
#[tokio::test]
async fn a_schedule_is_skipped_and_an_unreadable_child_is_reported() {
    let t = Routed::new()
        .route(
            "/projects/1/pipelines?",
            200,
            r#"[{"id":20,"status":"failed","source":"schedule"},
                {"id":10,"status":"success","source":"push","web_url":"https://gl/p/10"}]"#,
        )
        .route(
            "/projects/1/pipelines/10/jobs",
            200,
            r#"[{"id":1,"name":"deploy","stage":"deploy","status":"success"}]"#,
        )
        .route(
            "/projects/1/pipelines/10/bridges",
            200,
            r#"[{"id":2,"name":"trigger:other","status":"success",
                 "downstream_pipeline":{"id":99,"project_id":7,"status":"success"}},
                {"id":3,"name":"trigger:mine","status":"success",
                 "downstream_pipeline":{"id":98,"project_id":1,"status":"success"}}]"#,
        )
        .route("/projects/7/", 403, "{}")
        .route(
            "/projects/1/pipelines/98/jobs",
            200,
            r#"[{"id":4,"name":"publish:npm","stage":"release","status":"success"}]"#,
        );
    let got = wizard::suggest_deploy_markers(&client(t.clone()), &ProjectRef::Id(1), "main", None)
        .await
        .unwrap();
    assert_eq!(got.pipeline_id, Some(10));
    assert_eq!(got.pipeline_url.as_deref(), Some("https://gl/p/10"));
    assert_eq!(got.unread_children, ["trigger:other"]);
    let names: Vec<&str> = got.suggestions.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["deploy", "publish:npm"]);
    assert!(
        t.seen().iter().all(|p| !p.contains("/pipelines/20/")),
        "the schedule was never read: {:?}",
        t.seen()
    );
}

/// Below the children: a release child that triggers the per-region deploy.
/// At one level its `deploy:eu` was never seen; now it is offered, labelled
/// with the path to it, down to MARKER_DEPTH levels and no further.
#[tokio::test]
async fn suggestions_walk_grandchildren_and_stop_at_the_depth() {
    let bridge = |id: u64, name: &str, child: u64| {
        format!(
            r#"[{{"id":{id},"name":"{name}","status":"success",
                 "downstream_pipeline":{{"id":{child},"project_id":1,"status":"success"}}}}]"#
        )
    };
    let jobs = |id: u64, name: &str, stage: &str| {
        format!(r#"[{{"id":{id},"name":"{name}","stage":"{stage}","status":"success"}}]"#)
    };
    let t = Routed::new()
        .route(
            "/projects/1/pipelines?",
            200,
            r#"[{"id":10,"status":"success","source":"push"}]"#,
        )
        .route(
            "/projects/1/pipelines/10/jobs",
            200,
            &jobs(1, "build", "build"),
        )
        .route(
            "/projects/1/pipelines/10/bridges",
            200,
            &bridge(2, "trigger:release", 20),
        )
        .route(
            "/projects/1/pipelines/20/jobs",
            200,
            &jobs(3, "publish:images", "release"),
        )
        .route(
            "/projects/1/pipelines/20/bridges",
            200,
            &bridge(4, "trigger:eu", 30),
        )
        .route(
            "/projects/1/pipelines/30/jobs",
            200,
            &jobs(5, "deploy:eu", "deploy"),
        )
        .route(
            "/projects/1/pipelines/30/bridges",
            200,
            &bridge(6, "trigger:a", 40),
        )
        .route(
            "/projects/1/pipelines/40/jobs",
            200,
            &jobs(7, "deploy:region_a", "deploy"),
        )
        .route(
            "/projects/1/pipelines/40/bridges",
            200,
            &bridge(8, "trigger:deeper", 50),
        )
        .route(
            "/projects/1/pipelines/50/jobs",
            200,
            &jobs(9, "deploy:too_deep", "deploy"),
        );
    let got = wizard::suggest_deploy_markers(&client(t.clone()), &ProjectRef::Id(1), "main", None)
        .await
        .unwrap();
    let names: Vec<(&str, &str)> = got
        .suggestions
        .iter()
        .map(|s| (s.name.as_str(), s.pipeline.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("deploy:eu", "trigger:release / trigger:eu"),
            (
                "deploy:region_a",
                "trigger:release / trigger:eu / trigger:a"
            ),
            ("publish:images", "trigger:release"),
        ]
    );
    assert!(!got.truncated);
    let seen = t.seen();
    assert!(
        seen.iter().all(|p| !p.contains("/pipelines/50/")),
        "{seen:?}"
    );
    assert!(
        seen.iter().all(|p| !p.contains("/pipelines/40/bridges")),
        "the last level's bridges are not asked: {seen:?}"
    );
}

/// The walk reads at most MARKER_CHILDREN children, nearest first, and says
/// when it stopped; the request count is bounded whatever the tree.
#[tokio::test]
async fn suggestions_read_at_most_the_child_budget_and_say_so() {
    let bridges: Vec<String> = (0..(wizard::MARKER_CHILDREN as u64 + 3))
        .map(|i| {
            format!(
                r#"{{"id":{},"name":"trigger:c{i}","status":"success",
                     "downstream_pipeline":{{"id":{},"project_id":1,"status":"success"}}}}"#,
                100 + i,
                200 + i
            )
        })
        .collect();
    let mut t = Routed::new()
        .route(
            "/projects/1/pipelines?",
            200,
            r#"[{"id":10,"status":"success","source":"push"}]"#,
        )
        .route("/projects/1/pipelines/10/jobs", 200, "[]")
        .route(
            "/projects/1/pipelines/10/bridges",
            200,
            &format!("[{}]", bridges.join(",")),
        );
    for i in 0..(wizard::MARKER_CHILDREN as u64 + 3) {
        t = t
            .route(
                &format!("/projects/1/pipelines/{}/jobs", 200 + i),
                200,
                "[]",
            )
            .route(
                &format!("/projects/1/pipelines/{}/bridges", 200 + i),
                200,
                "[]",
            );
    }
    let got = wizard::suggest_deploy_markers(&client(t.clone()), &ProjectRef::Id(1), "main", None)
        .await
        .unwrap();
    assert!(got.truncated);
    let child_jobs = t
        .seen()
        .iter()
        .filter(|p| p.contains("/jobs") && !p.contains("/pipelines/10/"))
        .count();
    assert_eq!(child_jobs, wizard::MARKER_CHILDREN);
    assert!(
        t.seen().len() <= 3 + 2 * wizard::MARKER_CHILDREN,
        "{:?}",
        t.seen()
    );
}

#[tokio::test]
async fn a_ref_with_no_pipelines_suggests_nothing() {
    let t = Routed::new().route("/projects/1/pipelines?", 200, "[]");
    let got = wizard::suggest_deploy_markers(&client(t.clone()), &ProjectRef::Id(1), "main", None)
        .await
        .unwrap();
    assert_eq!(got.pipeline_id, None);
    assert!(got.suggestions.is_empty());
    assert_eq!(t.seen().len(), 1);
}

#[tokio::test]
async fn a_project_the_token_cannot_see_is_an_error_for_the_deploy_step() {
    let t = Routed::new().route("/projects/1/pipelines?", 404, "{}");
    let err = wizard::suggest_deploy_markers(&client(t), &ProjectRef::Id(1), "main", None)
        .await
        .unwrap_err();
    assert!(matches!(err, WizardError::NotFound { .. }), "{err:?}");
}

// ---------------------------------------------------------------------------
// glab's keyring item
// ---------------------------------------------------------------------------

/// A fake store. It records what it was asked and can only say yes, no or
/// "cannot ask": the trait has no way to hand back a value.
#[derive(Default)]
struct FakeProbe {
    present: Vec<(String, String)>,
    broken: bool,
    asked: Mutex<Vec<(String, String)>>,
}

impl KeyringProbe for FakeProbe {
    fn exists(&self, service: &str, user: &str) -> Result<bool, String> {
        self.asked
            .lock()
            .unwrap()
            .push((service.to_string(), user.to_string()));
        if self.broken {
            return Err("secret-tool is not installed".into());
        }
        Ok(self.present.iter().any(|(s, u)| s == service && u == user))
    }
}

#[test]
fn glab_s_item_is_offered_when_it_exists_and_only_then() {
    let probe = FakeProbe {
        present: vec![("glab:gitlab.com:token".into(), String::new())],
        ..FakeProbe::default()
    };
    assert_eq!(
        wizard::detect_cli_token(&probe, Provider::Gitlab, "https://gitlab.com"),
        CliTokenDetection::Found {
            source: TokenSource::Keyring {
                service: "glab:gitlab.com:token".into(),
                user: String::new(),
            }
        }
    );
    assert_eq!(
        wizard::detect_cli_token(&probe, Provider::Gitlab, "https://GitLab.Example.com:8443/"),
        CliTokenDetection::NotFound {
            service: "glab:gitlab.example.com:8443:token".into()
        }
    );
    assert_eq!(
        probe.asked.lock().unwrap()[0],
        ("glab:gitlab.com:token".to_string(), String::new()),
        "glab writes an EMPTY user"
    );

    let broken = FakeProbe {
        broken: true,
        ..FakeProbe::default()
    };
    assert!(matches!(
        wizard::detect_cli_token(&broken, Provider::Gitlab, "https://gitlab.com"),
        CliTokenDetection::Unavailable { .. }
    ));
    assert!(matches!(
        wizard::detect_cli_token(&probe, Provider::Gitlab, "gitlab.com"),
        CliTokenDetection::Unavailable { .. }
    ));
}

// ---------------------------------------------------------------------------
// build_config
// ---------------------------------------------------------------------------

fn answers() -> WizardAnswers {
    WizardAnswers {
        provider: Provider::Gitlab,
        account: "gitlab".into(),
        base_url: "https://gitlab.com".into(),
        token: TokenSource::Keyring {
            service: "glab:gitlab.com:token".into(),
            user: String::new(),
        },
        project: Some(ProjectRef::Id(42)),
        watch_id: "app-main".into(),
        ref_name: "main".into(),
        workflow: None,
        group: Default::default(),
        expect: Vec::new(),
        sources: vec!["push".into()],
        deploy_markers: vec!["deploy:production".into()],
        schedule_watch: true,
        preflight_ref: Some("pf/*".into()),
        primary: false,
        notify: Some(NotifyAnswers {
            deployed: true,
            blocking_failure: true,
            finished: false,
        }),
        launch_at_login: Some(true),
        live_secs: Some(5),
        watches: Vec::new(),
    }
}

fn load(text: &str) -> config::Config {
    config::parse_str(text, std::path::Path::new("config.toml"))
        .unwrap_or_else(|e| panic!("{e}\n{text}"))
        .config
}

/// From nothing: a file that loads, says what was asked, and round-trips.
#[test]
fn a_fresh_config_loads_and_means_the_answers() {
    let built = wizard::build_config(&answers(), None).unwrap();
    assert!(!built.edited_existing);
    assert_eq!(
        built.secondary_because, None,
        "a new file has no other primary"
    );
    assert!(
        built.toml.starts_with(wizard::NEW_FILE_HEADER),
        "{}",
        built.toml
    );
    assert!(wizard::find_token_prefix(&built.toml).is_none());

    let c = load(&built.toml);
    let account = &c.accounts["gitlab"];
    assert_eq!(account.base_url, "https://gitlab.com");
    assert_eq!(account.token, answers().token);
    let ids: Vec<&str> = c.watches.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(ids, ["app-main", "app-main-schedule", "app-main-preflight"]);
    let main = &c.watches[0];
    assert_eq!(main.project, ProjectRef::Id(42));
    assert_eq!(main.role, Role::Primary);
    assert_eq!(main.sources, ["push"]);
    assert_eq!(main.deploy_markers, ["deploy:production"]);
    assert_eq!(main.poll.live_secs, 5);
    assert!(!main.notify.finished && main.notify.deployed);
    let schedule = &c.watches[1];
    assert_eq!(schedule.role, Role::Secondary);
    assert_eq!(schedule.sources, ["schedule"]);
    assert_eq!(schedule.dive.only_when.as_deref(), Some("failed"));
    let preflight = &c.watches[2];
    assert_eq!(preflight.ref_pattern, "pf/*");
    assert_eq!(preflight.dive.bridges, "", "one request a tick");
    assert!(c.ui.launch_at_login);

    // Re-running with the same answers on the result changes nothing at all.
    let again = wizard::build_config(&answers(), Some(&built.toml)).unwrap();
    assert!(again.edited_existing);
    assert_eq!(again.toml, built.toml);
}

/// Re-running on the shipped example with answers that describe it is a
/// no-op, byte for byte: the scheduled and preflight watches it already has
/// (`hourly`, `preflights`) are recognised rather than duplicated.
#[test]
fn re_running_on_a_matching_config_changes_nothing() {
    let example = support::example_config_raw();
    let same = WizardAnswers {
        token: TokenSource::Keyring {
            service: "glab:gitlab.com:token".into(),
            user: String::new(),
        },
        project: Some(ProjectRef::Id(12345678)),
        watch_id: "main-push".into(),
        deploy_markers: vec!["deploy:origins".into(), "deploy:marketing".into()],
        notify: Some(NotifyAnswers {
            deployed: true,
            blocking_failure: true,
            finished: true,
        }),
        launch_at_login: Some(false),
        ..answers()
    };
    let built = wizard::build_config(&same, Some(&example)).unwrap();
    assert_eq!(built.toml, example);
}

/// Re-running on an existing file EDITS it: every comment and every other
/// watch survives, the changed values land, and new watches are appended.
#[test]
fn re_running_on_an_existing_config_edits_rather_than_clobbers() {
    let example = support::example_config_raw();
    let changed = WizardAnswers {
        project: Some(ProjectRef::Id(12345678)),
        watch_id: "main-push".into(),
        deploy_markers: vec!["deploy:origins".into()],
        token: TokenSource::Env("BRIDGEWATCH_TOKEN_GITLAB".into()),
        schedule_watch: true,
        preflight_ref: Some("release/*".into()),
        ..answers()
    };
    let built = wizard::build_config(&changed, Some(&example)).unwrap();

    for line in example.lines().filter(|l| l.trim_start().starts_with('#')) {
        assert!(built.toml.contains(line), "comment lost: {line}");
    }
    assert!(
        built
            .toml
            .contains("# names or \"re:\" regex; the first listed with a success = deployed")
    );

    let c = load(&built.toml);
    assert_eq!(
        c.accounts["gitlab"].token,
        TokenSource::Env("BRIDGEWATCH_TOKEN_GITLAB".into()),
        "the source is REPLACED, not merged into a two-source table"
    );
    assert_eq!(
        c.accounts["gitlab"].timeout_secs, 15,
        "the rest of the account kept"
    );
    let ids: Vec<&str> = c.watches.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(
        ids,
        ["main-push", "hourly", "preflights", "main-push-preflight"],
        "hourly already covers schedules; release/* is new"
    );
    assert_eq!(c.watches[0].deploy_markers, ["deploy:origins"]);
    assert_eq!(c.watches[0].jobs.entries().len(), 2, "overrides untouched");
    assert!(!c.watches[0].notify.finished, "the answer landed");
}

/// A second project added to a file that already has a primary watch joins
/// it as a SECONDARY watch. Two primaries make the tray icon the worse of the
/// two, which the file then warns about forever; the person running the wizard
/// again almost always meant "also watch this".
#[test]
fn a_new_watch_joins_a_file_that_has_a_primary_as_secondary() {
    let example = support::example_config_raw();
    let other = WizardAnswers {
        project: Some(ProjectRef::Id(7)),
        watch_id: "other-main".into(),
        schedule_watch: false,
        preflight_ref: None,
        ..answers()
    };
    let built = wizard::build_config(&other, Some(&example)).unwrap();

    assert_eq!(built.secondary_because.as_deref(), Some("main-push"));
    let c = load(&built.toml);
    let added = c.watches.iter().find(|w| w.id == "other-main").unwrap();
    assert_eq!(added.role, Role::Secondary);
    let primaries: Vec<&str> = c
        .watches
        .iter()
        .filter(|w| w.role.is_primary())
        .map(|w| w.id.as_str())
        .collect();
    assert_eq!(
        primaries,
        ["main-push"],
        "the existing primary is untouched"
    );
    assert!(
        !built
            .warnings
            .iter()
            .any(|w| w.message.contains("are primary")),
        "{:#?}",
        built.warnings
    );
    let block = built.toml.split("id = \"other-main\"").nth(1).unwrap();
    let block = block.split("\n\n").next().unwrap();
    assert!(
        block.lines().any(|l| l == "role = \"secondary\""),
        "the role is written out: {block}"
    );
}

/// Asking for it still makes a second primary, with the warning that says
/// what that means.
#[test]
fn a_new_watch_asked_to_be_primary_is_primary_beside_the_existing_one() {
    let example = support::example_config_raw();
    let other = WizardAnswers {
        project: Some(ProjectRef::Id(7)),
        watch_id: "other-main".into(),
        schedule_watch: false,
        preflight_ref: None,
        primary: true,
        ..answers()
    };
    let built = wizard::build_config(&other, Some(&example)).unwrap();

    assert_eq!(built.secondary_because, None);
    let c = load(&built.toml);
    let added = c.watches.iter().find(|w| w.id == "other-main").unwrap();
    assert_eq!(added.role, Role::Primary);
    assert!(
        built
            .warnings
            .iter()
            .any(|w| w.message.starts_with("2 watches are primary")),
        "{:#?}",
        built.warnings
    );
}

/// A file whose watches are all secondary has no primary to defer to, so the
/// new watch is the primary, exactly as on a fresh file. And the flag changes
/// nothing on a fresh file: the text is byte for byte the same either way.
#[test]
fn with_no_primary_in_the_file_the_new_watch_is_primary() {
    let existing = "[accounts.gitlab]\nbase_url = \"https://gitlab.com\"\n\n\
                    [[watches]]\nid = \"nightly\"\naccount = \"gitlab\"\nproject = 5\n\
                    ref = \"main\"\nrole = \"secondary\"\n";
    let other = WizardAnswers {
        schedule_watch: false,
        preflight_ref: None,
        ..answers()
    };
    let built = wizard::build_config(&other, Some(existing)).unwrap();
    assert_eq!(built.secondary_because, None);
    let c = load(&built.toml);
    assert_eq!(c.watches[1].role, Role::Primary);

    let fresh = wizard::build_config(&answers(), None).unwrap();
    let flagged = wizard::build_config(
        &WizardAnswers {
            primary: true,
            ..answers()
        },
        None,
    )
    .unwrap();
    assert_eq!(fresh.toml, flagged.toml);
}

/// Re-running for the watch that IS the primary keeps it primary: the rule is
/// about a new watch meeting another one, never about the watch itself.
#[test]
fn re_running_for_the_primary_watch_keeps_it_primary() {
    let example = support::example_config_raw();
    let same = WizardAnswers {
        project: Some(ProjectRef::Id(12345678)),
        watch_id: "main-push".into(),
        ..answers()
    };
    let built = wizard::build_config(&same, Some(&example)).unwrap();
    assert_eq!(built.secondary_because, None);
    let c = load(&built.toml);
    assert_eq!(c.watches[0].role, Role::Primary);
}

/// Answers that cannot be used are refused with every problem and its step,
/// and nothing is produced.
#[test]
fn bad_answers_are_refused_with_every_step_named() {
    let bad = WizardAnswers {
        account: " ".into(),
        base_url: "gitlab.com".into(),
        project: None,
        ref_name: String::new(),
        sources: vec!["pushh".into()],
        deploy_markers: vec!["re:(".into()],
        live_secs: Some(0),
        ..answers()
    };
    let WizardError::Answers(issues) = wizard::build_config(&bad, None).unwrap_err() else {
        panic!()
    };
    let steps: Vec<WizardStep> = issues.iter().map(|i| i.step).collect();
    for step in [
        WizardStep::Account,
        WizardStep::Project,
        WizardStep::Watch,
        WizardStep::Deploy,
        WizardStep::Preferences,
    ] {
        assert!(steps.contains(&step), "{step:?} missing from {issues:#?}");
    }
    assert!(issues.len() >= 7, "{issues:#?}");
}

/// ⛔ The config never carries a token. A token pasted where a variable name
/// or a command belongs is refused at the account step, before any text
/// exists...
#[test]
fn a_token_pasted_into_a_source_is_refused() {
    for token in [
        TokenSource::Env(TOKEN.into()),
        TokenSource::Env("glpat_SHAPED_BUT_VALID_NAME".into()),
        TokenSource::Command(vec!["echo".into(), TOKEN.into()]),
        TokenSource::Keyring {
            service: TOKEN.into(),
            user: String::new(),
        },
    ] {
        let result = wizard::build_config(
            &WizardAnswers {
                token: token.clone(),
                ..answers()
            },
            None,
        );
        match (&token, result) {
            // A valid identifier that merely starts with glpat_ is allowed: it
            // is not a token (tokens use a dash).
            (TokenSource::Env(v), Ok(built)) if v.starts_with("glpat_") => {
                assert!(wizard::find_token_prefix(&built.toml).is_none());
            }
            (_, Err(WizardError::Answers(issues))) => {
                assert!(
                    issues
                        .iter()
                        .any(|i| i.step == WizardStep::Account && i.field == "token"),
                    "{issues:#?}"
                );
                let text = format!("{issues:?}");
                assert!(
                    !text.contains("WIZARDSECRET"),
                    "the message quotes no token"
                );
            }
            (t, other) => panic!("{t:?}: {other:?}"),
        }
    }
}

/// ...and the final text is checked as a whole, so a token that slipped in
/// anywhere else (here, typed as a deploy marker) is refused too.
#[test]
fn a_token_anywhere_in_the_result_is_refused() {
    let err = wizard::build_config(
        &WizardAnswers {
            deploy_markers: vec![TOKEN.into()],
            ..answers()
        },
        None,
    )
    .unwrap_err();
    assert!(
        matches!(err, WizardError::TokenInConfig { prefix: "glpat-" }),
        "{err:?}"
    );
    assert!(!err.to_string().contains("WIZARDSECRET"), "{err}");
}

/// An account name with a dot is one key, not a nested table.
#[test]
fn a_dotted_account_name_is_written_as_one_key() {
    let built = wizard::build_config(
        &WizardAnswers {
            account: "gitlab.example.com".into(),
            base_url: "https://gitlab.example.com".into(),
            ..answers()
        },
        None,
    )
    .unwrap();
    let c = load(&built.toml);
    assert!(
        c.accounts.contains_key("gitlab.example.com"),
        "{}",
        built.toml
    );
    assert_eq!(c.watches[0].account, "gitlab.example.com");
}

/// A config that is not TOML is not overwritten: the wizard refuses to edit it.
#[test]
fn an_unparseable_existing_file_is_refused_not_replaced() {
    let err = wizard::build_config(&answers(), Some("this is [not toml")).unwrap_err();
    assert!(matches!(err, WizardError::Edit(_)), "{err:?}");
}

#[test]
fn account_and_watch_names_are_suggested() {
    use Provider::{Github, Gitlab};
    assert_eq!(
        wizard::suggest_account_name(Gitlab, "https://gitlab.com"),
        "gitlab"
    );
    assert_eq!(
        wizard::suggest_account_name(Gitlab, "https://code.acme.io/"),
        "code"
    );
    assert_eq!(wizard::suggest_account_name(Gitlab, "nonsense"), "gitlab");
    // ⚠ The first label of the API host is `api`, which names nothing; one
    // leading `api.` comes off first, exactly as gh's own service name does.
    assert_eq!(
        wizard::suggest_account_name(Github, "https://api.github.com"),
        "github"
    );
    assert_eq!(
        wizard::suggest_account_name(Github, "https://ghe.acme.com"),
        "ghe"
    );
    assert_eq!(
        wizard::suggest_account_name(Github, "https://api.acme.ghe.com"),
        "acme"
    );
    assert_eq!(wizard::suggest_account_name(Github, "nonsense"), "github");
    assert_eq!(
        wizard::suggest_watch_id("acme-corp/monorepo", "main"),
        "monorepo-main"
    );
    assert_eq!(
        wizard::suggest_watch_id("g/My App", "release/1.x"),
        "my-app-release-1-x"
    );
}

// ---------------------------------------------------------------------------
// The IPC failure shape
// ---------------------------------------------------------------------------

/// The shell sends `WizardFailure` over IPC, so its JSON shape is the
/// contract: a snake_case `kind`, the message, per-step issues for answer
/// errors and load diagnostics for an invalid result. No token, ever.
#[tokio::test]
async fn failures_serialise_with_a_kind_and_the_steps_to_revisit() {
    let bad = WizardAnswers {
        project: None,
        live_secs: Some(0),
        ..answers()
    };
    let err = wizard::build_config(&bad, None).unwrap_err();
    let json = serde_json::to_value(err.to_failure()).unwrap();
    assert_eq!(json["kind"], "answers");
    let steps: Vec<&str> = json["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["step"].as_str().unwrap())
        .collect();
    assert!(steps.contains(&"project"), "{json}");
    assert!(steps.contains(&"preferences"), "{json}");
    assert_eq!(json["diagnostics"], serde_json::json!([]));

    let t = Routed::new().route("/user", 401, "{}");
    let err = wizard::test_connection(&client(t), Provider::Gitlab)
        .await
        .unwrap_err();
    let json = serde_json::to_value(wizard::WizardFailure::from(&err)).unwrap();
    assert_eq!(json["kind"], "unauthorized");
    assert_eq!(json["issues"], serde_json::json!([]));
    assert!(!json.to_string().contains(TOKEN), "{json}");

    let err = wizard::build_config(
        &WizardAnswers {
            deploy_markers: vec![TOKEN.into()],
            ..answers()
        },
        None,
    )
    .unwrap_err();
    let json = serde_json::to_value(err.to_failure()).unwrap();
    assert_eq!(json["kind"], "token_in_config");
    assert!(!json.to_string().contains("WIZARDSECRET"), "{json}");

    let err = wizard::resolve_project(
        &client(Routed::new()),
        Provider::Gitlab,
        "https://gitlab.com",
        "nope",
    )
    .await
    .unwrap_err();
    assert_eq!(err.to_failure().kind, wizard::FailureKind::Answers);
    assert_eq!(err.step_issues()[0].step, WizardStep::Project);
}

/// `WizardAnswers` crosses IPC as JSON in both directions; this is the shape
/// the UI sends, with every token source spelled as the UI spells it.
#[test]
fn answers_arrive_as_json_in_the_documented_shape() {
    let sources = [
        (
            serde_json::json!({"keyring": {"service": "glab:gitlab.com:token", "user": ""}}),
            TokenSource::Keyring {
                service: "glab:gitlab.com:token".into(),
                user: String::new(),
            },
        ),
        (
            serde_json::json!({"env": "GITLAB_TOKEN"}),
            TokenSource::Env("GITLAB_TOKEN".into()),
        ),
        (
            serde_json::json!({"command": ["pass", "gitlab"]}),
            TokenSource::Command(vec!["pass".into(), "gitlab".into()]),
        ),
        (serde_json::json!({"own": true}), TokenSource::Own(true)),
    ];
    for (json, want) in sources {
        let answers: WizardAnswers = serde_json::from_value(serde_json::json!({
            "account": "gitlab",
            "base_url": "https://gitlab.com",
            "token": json,
            "project": 12345678,
            "watch_id": "distronode-com-main",
            "ref_name": "main",
            "sources": ["push"],
            "deploy_markers": ["deploy:origins"],
            "schedule_watch": true,
            "preflight_ref": "pf/*",
            "notify": {"deployed": true, "blocking_failure": true, "finished": false},
            "launch_at_login": true,
            "live_secs": 5
        }))
        .unwrap();
        assert_eq!(answers.token, want);
        assert_eq!(answers.project, Some(ProjectRef::Id(12345678)));
        let back = serde_json::to_value(&answers).unwrap();
        let again: WizardAnswers = serde_json::from_value(back).unwrap();
        assert_eq!(again, answers);
        wizard::build_config(&answers, None).unwrap();
    }
    // Missing keys take the defaults, and a path is a string.
    let partial: WizardAnswers =
        serde_json::from_value(serde_json::json!({"project": "g/p"})).unwrap();
    assert_eq!(partial.project, Some(ProjectRef::Path("g/p".into())));
    assert_eq!(partial.token, TokenSource::Own(true));
    assert_eq!(partial.sources, vec!["push".to_string()]);
}

// ---------------------------------------------------------------------------
// GitHub
// ---------------------------------------------------------------------------

/// The answers a github.com account produces, as the wizard's GitHub path
/// fills them in.
fn gh_answers() -> WizardAnswers {
    WizardAnswers {
        provider: Provider::Github,
        account: "github".into(),
        base_url: "https://api.github.com".into(),
        token: TokenSource::Keyring {
            service: "gh:github.com".into(),
            user: String::new(),
        },
        project: Some(ProjectRef::Path("acme-corp/monorepo".into())),
        watch_id: "monorepo-main".into(),
        ref_name: "main".into(),
        workflow: Some("ci.yml".into()),
        group: Default::default(),
        expect: Vec::new(),
        sources: vec!["push".into()],
        deploy_markers: vec!["publish".into()],
        schedule_watch: false,
        preflight_ref: None,
        primary: false,
        notify: Some(NotifyAnswers {
            deployed: true,
            blocking_failure: true,
            finished: false,
        }),
        launch_at_login: None,
        live_secs: None,
        watches: Vec::new(),
    }
}

/// A github.com account needs no `base_url`, `api_path` or `header` line: all
/// three default per provider, and writing them would pin today's values into
/// a file that should follow the code.
#[test]
fn a_github_config_writes_provider_and_lets_the_three_defaults_apply() {
    let built = wizard::build_config(&gh_answers(), None).unwrap();
    assert!(
        built.warnings.is_empty(),
        "a config the wizard wrote should need no explaining: {:?}",
        built.warnings
    );
    for absent in ["base_url", "api_path", "header"] {
        assert!(
            !built.toml.contains(absent),
            "{absent} was written:\n{}",
            built.toml
        );
    }
    assert!(
        built.toml.contains("provider = \"github\""),
        "{}",
        built.toml
    );

    let c = load(&built.toml);
    let account = &c.accounts["github"];
    assert_eq!(account.provider, Provider::Github);
    assert_eq!(account.base_url, "https://api.github.com");
    assert_eq!(account.api_path, "");
    assert_eq!(
        account.header,
        bridgewatch_core::config::AuthHeader::AuthorizationBearer
    );
    let watch = &c.watches[0];
    assert_eq!(watch.project, ProjectRef::Path("acme-corp/monorepo".into()));
    assert_eq!(watch.workflow.as_deref(), Some("ci.yml"));
    assert_eq!(watch.sources, ["push"]);
    // GitHub's budget is 5,000 an HOUR per token, not gitlab.com's 2,000 a
    // minute, so a new watch starts slower than GitLab's 5/60.
    assert_eq!(watch.poll.live_secs, wizard::GITHUB_LIVE_SECS);
    assert_eq!(watch.poll.idle_secs, wizard::GITHUB_IDLE_SECS);

    // Re-running on its own output changes nothing.
    let again = wizard::build_config(&gh_answers(), Some(&built.toml)).unwrap();
    assert_eq!(again.toml, built.toml);
}

/// A GitHub schedule watch shows one row per run, which has no bridges for
/// `only_when` to filter, so the wizard leaves it out; the GitLab schedule watch
/// keeps it (pinned in the test that builds one).
#[test]
fn a_github_schedule_watch_is_written_without_only_when() {
    let built = wizard::build_config(
        &WizardAnswers {
            schedule_watch: true,
            ..gh_answers()
        },
        None,
    )
    .unwrap();
    assert!(!built.toml.contains("only_when"), "{}", built.toml);
    let c = load(&built.toml);
    let schedule = &c.watches[1];
    assert_eq!(schedule.sources, ["schedule"]);
    assert_eq!(schedule.dive.only_when, None);
}

/// ⛔ The one check that matters most: the text the wizard shows for review
/// loads with NO errors and NO warnings of its own.
#[test]
fn a_github_config_validates_with_no_errors_and_no_warnings() {
    for answers in [
        gh_answers(),
        WizardAnswers {
            schedule_watch: true,
            ..gh_answers()
        },
        WizardAnswers {
            workflow: None,
            ..gh_answers()
        },
    ] {
        let built = wizard::build_config(&answers, None).unwrap();
        let loaded = config::parse_str(&built.toml, std::path::Path::new("config.toml"))
            .unwrap_or_else(|e| panic!("{e}\n{}", built.toml));
        assert!(
            loaded.warnings.is_empty(),
            "{:?}\n{}",
            loaded.warnings,
            built.toml
        );
    }
}

/// GitHub Enterprise Server is the one shape that needs both keys, and the
/// `api.` prefix is what tells it from GHEC data residency.
#[test]
fn an_enterprise_github_host_gets_base_url_and_the_right_api_path() {
    let ghes = WizardAnswers {
        account: "ghe".into(),
        base_url: "https://ghe.acme.com".into(),
        token: TokenSource::Keyring {
            service: "gh:ghe.acme.com".into(),
            user: String::new(),
        },
        ..gh_answers()
    };
    let built = wizard::build_config(&ghes, None).unwrap();
    let c = load(&built.toml);
    assert_eq!(c.accounts["ghe"].base_url, "https://ghe.acme.com");
    assert_eq!(c.accounts["ghe"].api_path, "/api/v3");

    // Data residency: an `api.` host, and therefore no prefix at all.
    let residency = WizardAnswers {
        account: "acme".into(),
        base_url: "https://api.acme.ghe.com".into(),
        ..ghes
    };
    let c = load(&wizard::build_config(&residency, None).unwrap().toml);
    assert_eq!(c.accounts["acme"].base_url, "https://api.acme.ghe.com");
    assert_eq!(c.accounts["acme"].api_path, "");
}

/// ⛔ A GitLab answer set writes no `provider` line at all, so every file
/// written before the key existed still round-trips and nothing in the settings
/// pane shows a key nobody chose.
#[test]
fn a_gitlab_config_gains_no_provider_line() {
    let built = wizard::build_config(&answers(), None).unwrap();
    assert!(!built.toml.contains("provider"), "{}", built.toml);
    assert_eq!(
        load(&built.toml).accounts["gitlab"].provider,
        Provider::Gitlab
    );
}

#[test]
fn what_people_type_for_a_github_repository_is_understood() {
    let p = |s: &str| wizard::parse_project_input(s, Provider::Github, "https://api.github.com");
    for typed in [
        "acme-corp/monorepo",
        " acme-corp/monorepo ",
        "https://github.com/acme-corp/monorepo",
        "https://github.com/acme-corp/monorepo.git",
        "https://github.com/acme-corp/monorepo/",
        // A URL carries more than two segments all the time; a repository is
        // exactly two, so the rest is trimmed.
        "https://github.com/acme-corp/monorepo/actions/runs/123",
        "https://ghe.acme.com/acme-corp/monorepo",
    ] {
        assert_eq!(
            p(typed).unwrap(),
            ProjectRef::Path("acme-corp/monorepo".into()),
            "{typed}"
        );
    }
    // ⛔ A numeric id is refused where it is typed, because `config::validate`
    // calls it an ERROR: writing it would produce a file the wizard's own final
    // check rejects.
    let err = p("12345678").unwrap_err();
    assert!(err.to_string().contains("owner/repo"), "{err}");
    // A TYPED three-segment path is refused rather than silently truncated to
    // something the user did not write.
    for bad in ["", "   ", "justaname", "a//b", "a/b/c", "a b/c"] {
        let WizardError::Input(issue) = p(bad).unwrap_err() else {
            panic!("{bad:?} was accepted")
        };
        assert_eq!(issue.step, WizardStep::Project, "{bad:?}");
    }
}

/// A URL copied from the address bar carries a query or a fragment (GitHub adds
/// `?tab=readme-ov-file`), and neither is part of the project's path: kept, it
/// became a project that 404s.
#[test]
fn a_pasted_url_loses_its_query_and_fragment() {
    for (provider, url) in [
        (
            Provider::Github,
            "https://github.com/acme-corp/monorepo?tab=readme-ov-file",
        ),
        (
            Provider::Github,
            "https://github.com/acme-corp/monorepo#readme",
        ),
        (
            Provider::Github,
            "https://github.com/acme-corp/monorepo.git?x=1",
        ),
        (
            Provider::Gitlab,
            "https://gitlab.com/acme-corp/monorepo?tab=readme",
        ),
        (Provider::Gitlab, "https://gitlab.com/acme-corp/monorepo#ci"),
        (
            Provider::Gitlab,
            "https://gitlab.com/acme-corp/monorepo/?a=b#c",
        ),
    ] {
        assert_eq!(
            wizard::parse_project_input(url, provider, &provider.default_base_url()).unwrap(),
            ProjectRef::Path("acme-corp/monorepo".into()),
            "{url}"
        );
    }
}

#[tokio::test]
async fn a_github_repository_resolves_to_the_path_it_must_be_written_as() {
    let t = Routed::new().route(
        "/repos/acme-corp/monorepo",
        200,
        r#"{"id":700,"full_name":"acme-corp/monorepo","name":"monorepo",
            "default_branch":"trunk","html_url":"https://github.com/acme-corp/monorepo"}"#,
    );
    let resolved = wizard::resolve_project(
        &gh_client(t.clone()),
        Provider::Github,
        "https://api.github.com",
        "https://github.com/acme-corp/monorepo/actions",
    )
    .await
    .unwrap();
    assert_eq!(resolved.path, "acme-corp/monorepo");
    assert_eq!(resolved.default_branch.as_deref(), Some("trunk"));
    // ⛔ The path, never the id: a github watch with a numeric project is a
    // validation ERROR, and the id GitHub reports has no endpoint that takes it.
    assert_eq!(
        resolved.project,
        ProjectRef::Path("acme-corp/monorepo".into())
    );
    assert_eq!(resolved.id, 700, "reported, but not what gets written");
    assert_eq!(t.seen(), ["/repos/acme-corp/monorepo"]);
}

/// A classic token has an `X-OAuth-Scopes` header and can be judged; a
/// fine-grained one has none, and saying nothing is the honest answer.
#[tokio::test]
async fn a_github_token_is_judged_only_when_github_says_what_it_can_do() {
    let classic = Routed::new()
        .route("/user", 200, GH_USER)
        .oauth_scopes("repo, read:org");
    let id = wizard::test_connection(&gh_client(classic), Provider::Github)
        .await
        .unwrap();
    assert_eq!(id.username, "octo");
    assert_eq!(id.scopes, ["repo", "read:org"]);
    assert!(id.warnings.is_empty(), "{:?}", id.warnings);

    let narrow = Routed::new()
        .route("/user", 200, GH_USER)
        .oauth_scopes("read:user");
    let id = wizard::test_connection(&gh_client(narrow), Provider::Github)
        .await
        .unwrap();
    assert_eq!(id.warnings.len(), 1, "{:?}", id.warnings);
    // ⚠ Names `repo`, and says why the two obvious guesses are wrong: there is
    // no actions:read classic scope, and `workflow` is a WRITE scope for
    // workflow files.
    assert!(id.warnings[0].contains("repo scope"), "{}", id.warnings[0]);
    assert!(
        !id.warnings[0].contains("read_api"),
        "GitLab's scope name reached a GitHub message: {}",
        id.warnings[0]
    );

    // No header at all: a fine-grained or App token. Unknown, and NOT warned
    // about, because it is the credential GitHub itself recommends.
    let fine_grained = Routed::new().route("/user", 200, GH_USER);
    let id = wizard::test_connection(&gh_client(fine_grained), Provider::Github)
        .await
        .unwrap();
    assert_eq!(id.token, TokenKind::Unknown);
    assert!(id.scopes.is_empty());
    assert!(id.warnings.is_empty(), "{:?}", id.warnings);
}

/// ⛔ `read_api` is a GitLab scope name and appears nowhere on GitHub. GitLab's
/// sentence is pinned byte for byte, because it is an error people have already
/// learned to act on.
#[tokio::test]
async fn a_refused_token_is_explained_in_its_own_provider_s_words() {
    let t = Routed::new().route("/user", 401, "{}");
    let err = wizard::test_connection(&client(t), Provider::Gitlab)
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "GitLab refused the token (401). Check that it has not expired or been revoked, \
         and that it has the read_api scope"
    );

    let t = Routed::new().route("/user", 401, "{}");
    let err = wizard::test_connection(&gh_client(t), Provider::Github)
        .await
        .unwrap_err();
    let text = format!("{err} {err:?}");
    assert!(text.contains("GitHub refused the token (401)"), "{text}");
    assert!(text.contains("Actions: read"), "{text}");
    assert!(!text.contains("read_api"), "{text}");
    assert!(!text.contains(GH_TOKEN), "{text}");

    // And the client's own message, which the CLI and the debug pane print.
    assert_eq!(
        ClientError::Auth {
            status: 403,
            provider: Provider::Gitlab,
        }
        .to_string(),
        "not authorised (403): check the token's scope (read_api) and that it can see this project"
    );
    let github = ClientError::Auth {
        status: 403,
        provider: Provider::Github,
    }
    .to_string();
    assert!(github.contains("repo scope"), "{github}");
    assert!(!github.contains("read_api"), "{github}");
}

/// `gh` keeps two items under `gh:<host>`; the EMPTY-account one is its active
/// slot, the one `gh auth switch` moves, and it is the one to read.
#[test]
fn gh_s_keyring_item_is_looked_for_at_the_web_host_with_an_empty_user() {
    let probe = FakeProbe {
        present: vec![("gh:github.com".into(), String::new())],
        ..FakeProbe::default()
    };
    assert_eq!(
        wizard::detect_cli_token(&probe, Provider::Github, "https://api.github.com"),
        CliTokenDetection::Found {
            source: TokenSource::Keyring {
                service: "gh:github.com".into(),
                user: String::new(),
            }
        }
    );
    assert_eq!(
        probe.asked.lock().unwrap()[0],
        ("gh:github.com".to_string(), String::new()),
        "the ACTIVE-account slot, not the login-keyed one"
    );
    // ⛔ The service is the WEB host: `api.` comes off github.com and off a
    // data-residency host, and GHES has no prefix to strip because its API is
    // a path.
    assert_eq!(
        wizard::gh_service_for("https://api.acme.ghe.com").as_deref(),
        Some("gh:acme.ghe.com")
    );
    assert_eq!(
        wizard::gh_service_for("https://ghe.acme.com").as_deref(),
        Some("gh:ghe.acme.com")
    );
    assert_eq!(wizard::gh_service_for("github.com"), None);
    assert!(matches!(
        wizard::detect_cli_token(&probe, Provider::Github, "https://ghe.acme.com"),
        CliTokenDetection::NotFound { .. }
    ));
}

/// ⛔ One instance, one identity: `https://GitLab.com:443/` is gitlab.com to
/// the keyring lookup, to the sign-in's origin check and to the account-name
/// suggestion alike. The wizard had its own host parser that kept the port, so
/// this spelling asked for `glab:gitlab.com:443:token`, an item glab never
/// writes. A non-default port is part of the identity and stays.
#[test]
fn an_instance_spelled_with_case_and_a_default_port_is_one_identity() {
    let spelled = "https://GitLab.com:443/";
    assert_eq!(
        bridgewatch_core::oauth::origin_of(spelled).as_deref(),
        Some("https://gitlab.com")
    );
    assert_eq!(
        bridgewatch_core::oauth::host_of(spelled).as_deref(),
        Some("gitlab.com")
    );
    assert_eq!(
        wizard::glab_service_for(spelled).as_deref(),
        Some("glab:gitlab.com:token")
    );
    assert_eq!(
        wizard::gh_service_for("https://API.GitHub.com:443").as_deref(),
        Some("gh:github.com")
    );
    assert_eq!(
        wizard::suggest_account_name(Provider::Gitlab, spelled),
        "gitlab"
    );
    assert_eq!(
        wizard::glab_service_for("https://gitlab.example.com:8443").as_deref(),
        Some("glab:gitlab.example.com:8443:token")
    );
    // Credentials in the URL give it no identity at all.
    assert_eq!(wizard::glab_service_for("https://me@gitlab.com"), None);
}

/// On GitHub the deploy step is one level deep by construction: there are no
/// bridges, so nothing walks anywhere, and the run it learns from is the run
/// the watch will follow.
#[tokio::test]
async fn github_deploy_suggestions_come_from_one_run_s_jobs() {
    let t = Routed::new()
        .route(
            "/repos/acme/web/actions/workflows/ci.yml/runs",
            200,
            r#"{"total_count":1,"workflow_runs":[
                {"id":55,"run_number":7,"head_sha":"abc","head_branch":"main",
                 "status":"completed","conclusion":"success","event":"push",
                 "html_url":"https://github.com/acme/web/actions/runs/55"}]}"#,
        )
        .route(
            "/repos/acme/web/actions/runs/55/jobs",
            200,
            r#"{"total_count":3,"jobs":[
                {"id":1,"name":"build","status":"completed","conclusion":"success"},
                {"id":2,"name":"publish","status":"completed","conclusion":"success"},
                {"id":3,"name":"deploy / production","status":"completed","conclusion":"success"}]}"#,
        );
    let got = wizard::suggest_deploy_markers(
        &gh_client(t.clone()),
        &ProjectRef::Path("acme/web".into()),
        "main",
        Some("ci.yml"),
    )
    .await
    .unwrap();

    assert_eq!(got.pipeline_id, Some(55));
    assert!(got.unread_children.is_empty());
    let names: Vec<&str> = got.suggestions.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["deploy / production", "publish"]);
    assert!(!names.contains(&"build"));
    // ⛔ Exactly two requests, and the FIRST is the chosen workflow's own runs:
    // without it the newest push run of any workflow supplies the names, and a
    // repository whose newest push run is a linter suggests nothing.
    assert_eq!(t.seen().len(), 2, "{:?}", t.seen());
    assert!(
        t.seen()[0].starts_with("/repos/acme/web/actions/workflows/ci.yml/runs"),
        "{:?}",
        t.seen()
    );
    assert!(
        t.seen().iter().all(|p| !p.contains("bridges")),
        "a GitHub run has no bridges and none were asked for: {:?}",
        t.seen()
    );

    // With no workflow chosen, the repository-wide list is used instead.
    let t = Routed::new().route(
        "/repos/acme/web/actions/runs?",
        200,
        r#"{"workflow_runs":[]}"#,
    );
    let got = wizard::suggest_deploy_markers(
        &gh_client(t.clone()),
        &ProjectRef::Path("acme/web".into()),
        "main",
        None,
    )
    .await
    .unwrap();
    assert_eq!(got.pipeline_id, None);
    assert!(
        t.seen()[0].starts_with("/repos/acme/web/actions/runs?"),
        "{:?}",
        t.seen()
    );
}

/// The answers a GitHub account cannot mean, each named on the step that has
/// the field.
#[test]
fn github_answers_that_cannot_work_are_refused_on_their_own_step() {
    let numeric = WizardAnswers {
        project: Some(ProjectRef::Id(12345678)),
        ..gh_answers()
    };
    let WizardError::Answers(issues) = wizard::build_config(&numeric, None).unwrap_err() else {
        panic!("a numeric project was accepted for a github account")
    };
    assert!(
        issues
            .iter()
            .any(|i| i.step == WizardStep::Project && i.message.contains("owner/repo")),
        "{issues:#?}"
    );

    // A GitLab source on a GitHub account is answered 200 with no rows, so the
    // watch would look empty and the API would agree with it.
    let gitlab_source = WizardAnswers {
        sources: vec!["merge_request_event".into()],
        ..gh_answers()
    };
    let WizardError::Answers(issues) = wizard::build_config(&gitlab_source, None).unwrap_err()
    else {
        panic!("a GitLab source was accepted for a github account")
    };
    assert!(issues.iter().any(|i| i.field == "sources"), "{issues:#?}");
    // ...and `push` is the one value both vocabularies share.
    assert!(wizard::build_config(&gh_answers(), None).is_ok());

    // A `pf/*` preflight watch is a GitLab idiom; a GitHub account is told so
    // on the watch step rather than handed a file without the watch it asked for.
    let preflight = WizardAnswers {
        preflight_ref: Some("pf/*".into()),
        ..gh_answers()
    };
    let WizardError::Answers(issues) = wizard::build_config(&preflight, None).unwrap_err() else {
        panic!("a preflight watch was accepted for a github account")
    };
    assert!(
        issues
            .iter()
            .any(|i| i.step == WizardStep::Watch && i.field == "preflight_ref"),
        "{issues:#?}"
    );

    // A workflow on a GitLab account is inert, and `config::validate` warns
    // about it, so the wizard never writes one.
    let gitlab_workflow = WizardAnswers {
        workflow: Some("ci.yml".into()),
        ..answers()
    };
    let WizardError::Answers(issues) = wizard::build_config(&gitlab_workflow, None).unwrap_err()
    else {
        panic!("a workflow was accepted for a gitlab account")
    };
    assert!(
        issues
            .iter()
            .any(|i| i.step == WizardStep::Watch && i.field == "workflow"),
        "{issues:#?}"
    );
}

/// The provider crosses IPC as a plain string, and its absence is `gitlab`, so
/// a payload written before the key existed means what it always did.
#[test]
fn github_answers_arrive_as_json_with_provider_and_workflow() {
    let answers: WizardAnswers = serde_json::from_value(serde_json::json!({
        "provider": "github",
        "account": "github",
        "base_url": "https://api.github.com",
        "token": {"keyring": {"service": "gh:github.com", "user": ""}},
        "project": "acme-corp/monorepo",
        "watch_id": "monorepo-main",
        "ref_name": "main",
        "workflow": "ci.yml",
        "sources": ["push"],
        "deploy_markers": ["publish"]
    }))
    .unwrap();
    assert_eq!(answers.provider, Provider::Github);
    assert_eq!(answers.workflow.as_deref(), Some("ci.yml"));
    wizard::build_config(&answers, None).unwrap();

    let partial: WizardAnswers =
        serde_json::from_value(serde_json::json!({"project": "g/p"})).unwrap();
    assert_eq!(partial.provider, Provider::Gitlab);
    assert_eq!(partial.workflow, None);
}

/// A GitHub token pasted where a variable NAME or a command belongs is refused
/// like a GitLab one, while a GitLab file is still judged only by GitLab's
/// prefixes, so a `ghs_` in a branch pattern changes nothing there.
#[test]
fn github_token_shapes_are_refused_for_github_and_ignored_for_gitlab() {
    for (pasted, secret) in [
        ("ghp_SECRETPART1", "SECRETPART1"),
        ("github_pat_SECRETPART2", "SECRETPART2"),
        ("gho_SECRETPART3", "SECRETPART3"),
        ("ghs_SECRETPART4", "SECRETPART4"),
    ] {
        let answers = WizardAnswers {
            token: TokenSource::Env(pasted.into()),
            ..gh_answers()
        };
        let WizardError::Answers(issues) = wizard::build_config(&answers, None).unwrap_err() else {
            panic!("{pasted} was accepted as a variable name")
        };
        assert!(
            issues
                .iter()
                .any(|i| i.field == "token" && i.message.contains("looks like a token")),
            "{issues:#?}"
        );
        let text = format!("{issues:?}");
        assert!(!text.contains(secret), "the value was echoed: {text}");
    }
    let gitlab = WizardAnswers {
        ref_name: "ghs_release".into(),
        ..answers()
    };
    assert!(wizard::build_config(&gitlab, None).is_ok());
    assert_eq!(
        wizard::find_token_prefix("ghp_abc"),
        None,
        "GitLab's list is unchanged"
    );
}

// ---------------------------------------------------------------------------
// One-click setup: recent_projects, rank_recent, and N watches in one write
// ---------------------------------------------------------------------------

use bridgewatch_core::wizard::{ListedBy, QuickWatch, RecentListing, RecentProject};

/// A GitLab `GET /projects?simple=true` row, in the documented shape.
fn gl_row(id: u64, path: &str, branch: Option<&str>, active: Option<&str>) -> String {
    serde_json::json!({
        "id": id,
        "path_with_namespace": path,
        "name": path.rsplit('/').next(),
        "default_branch": branch,
        "web_url": format!("https://gitlab.com/{path}"),
        "last_activity_at": active,
    })
    .to_string()
}

/// A GitHub `GET /user/repos` row, in the documented shape.
fn gh_row(id: u64, full_name: &str, pushed_at: Option<&str>) -> String {
    serde_json::json!({
        "id": id,
        "full_name": full_name,
        "name": full_name.rsplit('/').next(),
        "default_branch": "main",
        "html_url": format!("https://github.com/{full_name}"),
        "pushed_at": pushed_at,
    })
    .to_string()
}

fn ids(projects: &[RecentProject]) -> Vec<u64> {
    projects.iter().map(|p| p.project.id).collect()
}

fn ticked(projects: &[RecentProject]) -> Vec<u64> {
    projects
        .iter()
        .filter(|p| p.ticked)
        .map(|p| p.project.id)
        .collect()
}

/// Twelve projects out of order: the list is the ten newest by
/// `last_activity_at`, newest first, and the top three start ticked. An empty
/// repository (no default branch) is listed but not ticked, so the fourth
/// newest takes its place; a row with no timestamp ranks after every dated
/// one. ONE list request, although the answer says there is a second page.
#[tokio::test]
async fn the_one_click_list_is_the_ten_newest_with_the_top_three_ticked_from_one_request() {
    let mut rows = Vec::new();
    // ids 1..=11, active on day `id` of November, so 11 is the newest...
    for id in 1..=11u64 {
        let when = format!("2026-11-{id:02}T08:00:00.000Z");
        let branch = (id != 10).then_some("main");
        rows.push(gl_row(id, &format!("g/p{id}"), branch, Some(&when)));
    }
    // ...and 12 has no timestamp at all.
    rows.push(gl_row(12, "g/p12", Some("main"), None));
    // Shuffled, so the order is the sort's and not the API's.
    rows.swap(0, 11);
    rows.swap(3, 7);
    let body = format!("[{}]", rows.join(","));
    let t = Routed::new()
        .route("/user", 200, PERSONAL_USER)
        .pages("/projects?", vec![(200, body.as_str(), Some("2"))]);

    let listing = wizard::recent_projects(
        &client(t.clone()),
        Provider::Gitlab,
        &TokenKind::Personal,
        "https://gitlab.com/",
    )
    .await
    .unwrap();
    let RecentListing::Projects {
        projects,
        listed_by,
    } = listing
    else {
        panic!("expected projects, got {listing:?}");
    };
    assert_eq!(ids(&projects), vec![11, 10, 9, 8, 7, 6, 5, 4, 3, 2]);
    assert_eq!(
        ticked(&projects),
        vec![11, 9, 8],
        "p10 is an empty repository"
    );
    assert_eq!(
        projects[0].project.last_activity_at.as_deref(),
        Some("2026-11-11T08:00:00.000Z")
    );
    assert_eq!(
        listed_by,
        ListedBy {
            provider: Provider::Gitlab,
            origin: "https://gitlab.com".into()
        }
    );

    let lists: Vec<_> = t
        .seen()
        .into_iter()
        .filter(|p| p.starts_with("/projects?"))
        .collect();
    assert_eq!(lists.len(), 1, "one list call per account: {lists:?}");
    assert!(
        lists[0].contains("order_by=last_activity_at"),
        "{}",
        lists[0]
    );
}

/// The same on GitHub, from `pushed_at`, with one `/user/repos` request.
#[tokio::test]
async fn a_github_account_ranks_by_pushed_at_from_one_request() {
    let rows = [
        gh_row(1, "acme/old", Some("2026-01-01T00:00:00Z")),
        gh_row(2, "acme/new", Some("2026-11-06T09:30:00Z")),
        gh_row(3, "acme/mid", Some("2026-06-01T00:00:00Z")),
        gh_row(4, "acme/never", None),
    ];
    let body = format!("[{}]", rows.join(","));
    let t = Routed::new().pages(
        "/user/repos?",
        vec![(
            200,
            body.as_str(),
            Some("https://api.github.com/user/repos?page=2"),
        )],
    );
    let listing = wizard::recent_projects(
        &gh_client(t.clone()),
        Provider::Github,
        &TokenKind::Unknown,
        "https://api.github.com",
    )
    .await
    .unwrap();
    let RecentListing::Projects {
        projects,
        listed_by,
    } = listing
    else {
        panic!("{listing:?}")
    };
    assert_eq!(ids(&projects), vec![2, 3, 1, 4]);
    assert_eq!(ticked(&projects), vec![2, 3, 1]);
    assert_eq!(listed_by.provider, Provider::Github);
    assert_eq!(listed_by.origin, "https://api.github.com");
    assert_eq!(
        t.seen()
            .iter()
            .filter(|p| p.starts_with("/user/repos"))
            .count(),
        1
    );
}

/// ⚠️ An absent or unreadable timestamp is not invented: the row keeps `None`
/// (the UI then shows no "active" label) and ranks after every dated row,
/// keeping the API's order among its kind.
#[test]
fn an_absent_timestamp_stays_absent_and_ranks_last() {
    let summary = |id: u64, active: Option<&str>| wizard::ProjectSummary {
        id,
        path: format!("g/p{id}"),
        name: None,
        default_branch: Some("main".into()),
        web_url: None,
        last_activity_at: active.map(str::to_string),
    };
    let ranked = wizard::rank_recent(vec![
        summary(1, None),
        summary(2, Some("not a time")),
        summary(3, Some("2026-11-01T00:00:00+02:00")),
        summary(4, Some("2026-10-31T23:00:00Z")),
    ]);
    // 3 is 22:00Z on the 31st, an hour BEFORE 4: the offset is read.
    assert_eq!(ids(&ranked), vec![4, 3, 1, 2]);
    assert_eq!(ranked[2].project.last_activity_at, None);
    assert_eq!(ticked(&ranked), vec![4, 3, 1]);
    assert!(wizard::rank_recent(Vec::new()).is_empty(), "empty is empty");
}

/// A token that cannot list gets no list and no error: the step-by-step
/// wizard still works for it. A project token is not even asked.
#[tokio::test]
async fn a_token_that_cannot_list_gets_no_one_click_list() {
    let t = Routed::new();
    let listing = wizard::recent_projects(
        &client(t.clone()),
        Provider::Gitlab,
        &TokenKind::Project {
            project_id: Some(7),
        },
        "https://gitlab.com",
    )
    .await
    .unwrap();
    assert!(
        matches!(listing, RecentListing::Unlisted { .. }),
        "{listing:?}"
    );
    assert!(t.seen().is_empty());
    for status in [403u16, 404] {
        let t = Routed::new().route("/projects?", status, "{}");
        let listing = wizard::recent_projects(
            &client(t),
            Provider::Gitlab,
            &TokenKind::Personal,
            "https://gitlab.com",
        )
        .await
        .unwrap();
        assert!(
            matches!(listing, RecentListing::Unlisted { .. }),
            "{status}"
        );
    }
    let t = Routed::new().route("/projects?", 401, "{}");
    assert!(matches!(
        wizard::recent_projects(
            &client(t),
            Provider::Gitlab,
            &TokenKind::Personal,
            "https://gitlab.com"
        )
        .await,
        Err(WizardError::Unauthorized { .. })
    ));
}

fn gitlab_com() -> ListedBy {
    ListedBy::for_instance(Provider::Gitlab, "https://gitlab.com").unwrap()
}

fn quick(id: u64, path: &str, marker: Option<&str>) -> QuickWatch {
    QuickWatch {
        project: ProjectRef::Id(id),
        path: path.into(),
        ref_name: "main".into(),
        deploy_markers: marker.map(|m| vec![m.to_string()]).unwrap_or_default(),
        listed_by: gitlab_com(),
    }
}

/// The answers a one-click setup sends: the account, and N watches.
fn quick_answers(watches: Vec<QuickWatch>) -> WizardAnswers {
    WizardAnswers {
        project: None,
        watch_id: String::new(),
        ref_name: String::new(),
        deploy_markers: Vec::new(),
        schedule_watch: false,
        preflight_ref: None,
        watches,
        ..answers()
    }
}

/// Every ticked watch is in the ONE text the save writes: the first is the
/// primary, the rest are secondary, each with its own id, branch and the
/// marker the deploy ranking picked.
#[test]
fn one_click_builds_every_ticked_watch_into_one_config() {
    let built = wizard::build_config(
        &quick_answers(vec![
            quick(11, "g/web", Some("deploy:production")),
            quick(9, "g/api", None),
            quick(8, "g/docs-site", Some("pages")),
        ]),
        None,
    )
    .unwrap();
    let cfg = load(&built.toml);
    let got: Vec<_> = cfg
        .watches
        .iter()
        .map(|w| {
            (
                w.id.as_str(),
                w.account.as_str(),
                w.project.clone(),
                w.ref_pattern.as_str(),
                w.role,
                w.deploy_markers.clone(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            (
                "web-main",
                "gitlab",
                ProjectRef::Id(11),
                "main",
                Role::Primary,
                vec!["deploy:production".to_string()]
            ),
            (
                "api-main",
                "gitlab",
                ProjectRef::Id(9),
                "main",
                Role::Secondary,
                vec![]
            ),
            (
                "docs-site-main",
                "gitlab",
                ProjectRef::Id(8),
                "main",
                Role::Secondary,
                vec!["pages".to_string()]
            ),
        ]
    );
    assert_eq!(built.added, vec!["web-main", "api-main", "docs-site-main"]);
    assert!(built.already_watched.is_empty());
    assert_eq!(built.secondary_because, None);
    // No schedule or preflight watch rides along, whatever the answers say.
    assert_eq!(cfg.watches.len(), 3);
}

/// ⛔ All or nothing: one watch the core cannot load refuses the whole set,
/// so no write can carry two of three.
#[test]
fn one_bad_watch_refuses_the_whole_set() {
    let mut bad = quick(9, "g/api", None);
    bad.ref_name = String::new();
    let err = wizard::build_config(
        &quick_answers(vec![
            quick(11, "g/web", None),
            bad,
            quick(8, "g/docs", None),
        ]),
        None,
    )
    .unwrap_err();
    let WizardError::Answers(issues) = &err else {
        panic!("{err:?}")
    };
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert_eq!(issues[0].step, WizardStep::Account);
    assert_eq!(issues[0].field, "watches");
    assert!(issues[0].message.contains("g/api"), "{}", issues[0].message);
}

/// Running the one-click setup again over its own result adds nothing and
/// changes nothing; a watch the file has by PATH, or under another account on
/// the same server, counts as already watched too.
#[test]
fn re_running_one_click_never_duplicates_a_watch() {
    let picks = vec![quick(11, "g/web", None), quick(9, "g/api", None)];
    let first = wizard::build_config(&quick_answers(picks.clone()), None)
        .unwrap()
        .toml;
    let again = wizard::build_config(&quick_answers(picks), Some(&first)).unwrap();
    assert_eq!(again.toml, first, "a re-run rewrote the file");
    assert!(again.added.is_empty());
    assert_eq!(again.already_watched, vec!["web-main", "api-main"]);

    // A hand-written file: g/web by path, g/api under another account on
    // gitlab.com, and an unrelated watch already holding the id `docs-main`.
    let existing = r#"
[accounts.gitlab]
base_url = "https://gitlab.com"
token = { keyring = { service = "glab:gitlab.com:token", user = "" } }

[accounts.work]
base_url = "https://GitLab.com/"
token = { env = "WORK_TOKEN" }

[[watches]]
id = "mine"
account = "gitlab"
project = "G/Web"
ref = "main"
deploy_markers = ["deploy"]

[[watches]]
id = "theirs"
account = "work"
project = 9
ref = "main"
role = "secondary"

[[watches]]
id = "docs-main"
account = "gitlab"
project = 1
ref = "main"
role = "secondary"
"#;
    let built = wizard::build_config(
        &quick_answers(vec![
            quick(11, "g/web", None),
            quick(9, "g/api", None),
            quick(8, "g/docs", None),
            // The same project twice in one list is one watch.
            quick(8, "g/docs", None),
        ]),
        Some(existing),
    )
    .unwrap();
    assert_eq!(built.already_watched, vec!["mine", "theirs"]);
    assert_eq!(built.added, vec!["docs-main-2"], "the id is made unique");
    assert_eq!(built.secondary_because.as_deref(), Some("mine"));
    let cfg = load(&built.toml);
    assert_eq!(cfg.watches.len(), 4);
    let docs = cfg.watches.iter().find(|w| w.id == "docs-main-2").unwrap();
    assert_eq!(docs.project, ProjectRef::Id(8));
    assert_eq!(docs.role, Role::Secondary, "the file already has a primary");
    assert!(
        built.toml.starts_with(existing),
        "the existing text is kept byte for byte:\n{}",
        built.toml
    );
}

/// ⛔ A watch binds only to the account that listed it. A list made on one
/// server (or by the other provider) is refused for an account written with
/// another, and nothing is built.
#[test]
fn a_one_click_watch_binds_only_to_the_account_that_listed_it() {
    let mut elsewhere = quick(11, "g/web", None);
    elsewhere.listed_by =
        ListedBy::for_instance(Provider::Gitlab, "https://gitlab.example.com").unwrap();
    let mut other_provider = quick(9, "g/api", None);
    other_provider.listed_by = ListedBy {
        provider: Provider::Github,
        origin: "https://gitlab.com".into(),
    };
    let err = wizard::build_config(
        &quick_answers(vec![elsewhere, other_provider, quick(8, "g/docs", None)]),
        None,
    )
    .unwrap_err();
    let issues = err.step_issues();
    assert_eq!(issues.len(), 2, "{issues:?}");
    assert!(issues.iter().all(|i| i.field == "watches"));
    assert!(
        issues[0].message.contains("https://gitlab.example.com"),
        "{}",
        issues[0].message
    );

    // The same list, for the account it was made by, builds; a base_url
    // spelled differently is the same server.
    let mut answers = quick_answers(vec![quick(11, "g/web", None)]);
    answers.base_url = "https://GitLab.com:443/".into();
    assert!(wizard::build_config(&answers, None).is_ok());

    // GitHub: a repository is written as owner/repo, never an id.
    let gh = ListedBy::for_instance(Provider::Github, "https://api.github.com").unwrap();
    let mut answers = WizardAnswers {
        watches: vec![QuickWatch {
            project: ProjectRef::Id(5),
            path: "acme/web".into(),
            ref_name: "main".into(),
            deploy_markers: Vec::new(),
            listed_by: gh.clone(),
        }],
        project: None,
        workflow: None,
        ..gh_answers()
    };
    assert!(wizard::build_config(&answers, None).is_err());
    answers.watches[0].project = ProjectRef::Path("acme/web".into());
    let cfg = load(&wizard::build_config(&answers, None).unwrap().toml);
    assert_eq!(cfg.watches[0].project, ProjectRef::Path("acme/web".into()));
    assert_eq!(cfg.watches[0].account, "github");
}

/// ⛔ The save is ONE atomic write of the whole text: a failure part way
/// through (some bytes of the sibling written, then an error) leaves the old
/// config byte-identical and no temporary file behind.
#[test]
fn a_write_that_fails_part_way_leaves_the_old_config_byte_identical() {
    let dir = std::env::temp_dir().join(format!("bw-oneclick-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");
    let old = wizard::build_config(&answers(), None).unwrap().toml;
    std::fs::write(&path, &old).unwrap();

    let built = wizard::build_config(
        &quick_answers(vec![
            quick(11, "g/web", None),
            quick(9, "g/api", None),
            quick(8, "g/docs", None),
        ]),
        Some(&old),
    )
    .unwrap();
    assert_eq!(built.added.len(), 3);

    let mut calls = 0;
    let result = config::write_atomic_with(&path, &built.toml, |temp, text| {
        calls += 1;
        std::fs::write(temp, &text[..text.len() / 2])?;
        Err(std::io::Error::other("disk full"))
    });
    assert!(result.is_err());
    assert_eq!(calls, 1, "one write for every watch");
    assert_eq!(std::fs::read(&path).unwrap(), old.as_bytes());
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != "config.toml")
        .collect();
    assert!(leftovers.is_empty(), "left behind: {leftovers:?}");

    // And the same write that does not fail lands all three at once.
    config::write_atomic(&path, &built.toml).unwrap();
    assert_eq!(
        load(&std::fs::read_to_string(&path).unwrap()).watches.len(),
        6
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The wire shapes the webview reads and sends.
#[test]
fn the_one_click_shapes_are_the_ones_api_ts_reads() {
    let listing = RecentListing::Projects {
        projects: wizard::rank_recent(vec![wizard::ProjectSummary {
            id: 1,
            path: "g/a".into(),
            name: None,
            default_branch: Some("main".into()),
            web_url: None,
            last_activity_at: None,
        }]),
        listed_by: gitlab_com(),
    };
    assert_eq!(
        serde_json::to_value(&listing).unwrap(),
        serde_json::json!({
            "mode": "projects",
            "projects": [{
                "id": 1, "path": "g/a", "name": null, "default_branch": "main",
                "web_url": null, "last_activity_at": null, "ticked": true
            }],
            "listed_by": {"provider": "gitlab", "origin": "https://gitlab.com"}
        })
    );
    let unlisted = RecentListing::Unlisted { reason: "r".into() };
    assert_eq!(
        serde_json::to_value(&unlisted).unwrap(),
        serde_json::json!({"mode": "unlisted", "reason": "r"})
    );
    let answers: WizardAnswers = serde_json::from_value(serde_json::json!({
        "account": "gitlab", "base_url": "https://gitlab.com", "token": {"own": true},
        "watches": [{
            "project": 11, "path": "g/web", "ref_name": "main",
            "listed_by": {"provider": "gitlab", "origin": "https://gitlab.com"}
        }]
    }))
    .unwrap();
    assert_eq!(answers.watches[0].deploy_markers, Vec::<String>::new());
    assert!(wizard::build_config(&answers, None).is_ok());
}

// ---------------------------------------------------------------------------
// GitHub: a commit group (2.1)
// ---------------------------------------------------------------------------

fn commit_group_answers() -> WizardAnswers {
    WizardAnswers {
        group: bridgewatch_core::config::GroupMode::Commit,
        expect: vec![
            "ci.yml".into(),
            " release.yml ".into(),
            "ci.yml".into(),
            "".into(),
        ],
        ..gh_answers()
    }
}

/// One row per push: `group = "commit"` and `expect` (trimmed, no repeats, no
/// empties) are written, `workflow` is not (a group follows every workflow),
/// and the file loads with no warning of its own.
#[test]
fn a_github_commit_group_is_written_with_its_expect_and_without_a_workflow() {
    let built = wizard::build_config(&commit_group_answers(), None).unwrap();
    let loaded = config::parse_str(&built.toml, std::path::Path::new("config.toml"))
        .unwrap_or_else(|e| panic!("{e}\n{}", built.toml));
    assert!(
        loaded.warnings.is_empty(),
        "{:?}\n{}",
        loaded.warnings,
        built.toml
    );
    let watch = &loaded.config.watches[0];
    assert_eq!(watch.group, bridgewatch_core::config::GroupMode::Commit);
    assert_eq!(watch.expect, ["ci.yml", "release.yml"]);
    assert_eq!(watch.workflow, None, "{}", built.toml);

    // Re-running on its own output changes nothing.
    let again = wizard::build_config(&commit_group_answers(), Some(&built.toml)).unwrap();
    assert_eq!(again.toml, built.toml);
}

/// A re-run that asks for a commit group sets it on an existing run-mode
/// watch; a run-mode answer over a commit group leaves the file's choice alone.
#[test]
fn a_rerun_sets_a_commit_group_and_never_takes_one_away() {
    let run_mode = wizard::build_config(&gh_answers(), None).unwrap();
    let grouped = wizard::build_config(&commit_group_answers(), Some(&run_mode.toml)).unwrap();
    let watch = &load(&grouped.toml).watches[0];
    assert_eq!(watch.group, bridgewatch_core::config::GroupMode::Commit);
    assert_eq!(watch.expect, ["ci.yml", "release.yml"]);

    let back = wizard::build_config(&gh_answers(), Some(&grouped.toml)).unwrap();
    let watch = &load(&back.toml).watches[0];
    assert_eq!(watch.group, bridgewatch_core::config::GroupMode::Commit);
    assert_eq!(watch.expect, ["ci.yml", "release.yml"]);
}

/// A commit group follows every workflow: asking for one on a watch that names
/// a workflow takes the workflow out (Seer, #84), and the file loads clean.
#[test]
fn asking_for_a_commit_group_takes_out_the_watchs_workflow() {
    let run_mode = wizard::build_config(&gh_answers(), None).unwrap();
    assert_eq!(
        load(&run_mode.toml).watches[0].workflow.as_deref(),
        Some("ci.yml")
    );
    let grouped = wizard::build_config(&commit_group_answers(), Some(&run_mode.toml)).unwrap();
    let loaded = config::parse_str(&grouped.toml, std::path::Path::new("config.toml")).unwrap();
    assert!(
        loaded.warnings.is_empty(),
        "{:?}\n{}",
        loaded.warnings,
        grouped.toml
    );
    let watch = &loaded.config.watches[0];
    assert_eq!(watch.workflow, None, "{}", grouped.toml);
    assert_eq!(watch.group, bridgewatch_core::config::GroupMode::Commit);
}

/// A GitLab answer carrying a group (a UI that sent it anyway) writes none.
#[test]
fn a_gitlab_watch_never_gets_a_group_or_expect() {
    let built = wizard::build_config(
        &WizardAnswers {
            group: bridgewatch_core::config::GroupMode::Commit,
            expect: vec!["ci.yml".into()],
            ..answers()
        },
        None,
    )
    .unwrap();
    assert!(!built.toml.contains("group"), "{}", built.toml);
    assert!(!built.toml.contains("expect"), "{}", built.toml);
}

/// The suggestions come from ONE page of runs: the workflow files of the
/// newest three commits, the ones every push ran first.
#[tokio::test]
async fn expect_suggestions_are_the_workflows_of_the_newest_pushes_from_one_request() {
    let run = |id: u64, sha: &str, path: &str| {
        format!(
            r#"{{"id":{id},"head_sha":"{sha}","head_branch":"main","status":"completed",
                "conclusion":"success","event":"push","path":"{path}"}}"#
        )
    };
    let runs = [
        run(9, "c3", ".github/workflows/ci.yml"),
        run(8, "c3", ".github/workflows/docs.yml"),
        run(7, "c3", ".github/workflows/release.yml"),
        run(6, "c2", ".github/workflows/ci.yml"),
        run(5, "c2", ".github/workflows/release.yml"),
        run(4, "c1", ".github/workflows/ci.yml"),
        run(3, "c1", ".github/workflows/release.yml"),
        run(2, "c1", ".github/workflows/ci.yml"),
        run(1, "c0", ".github/workflows/old.yml"),
    ];
    // A run of a dynamic or reusable workflow carries a ref after its path.
    let runs = [
        run(10, "c3", ".github/workflows/ci.yml@refs/pull/12/merge"),
        runs[0].clone(),
        runs[1].clone(),
        runs[2].clone(),
        runs[3].clone(),
        runs[4].clone(),
        runs[5].clone(),
        runs[6].clone(),
        runs[7].clone(),
        runs[8].clone(),
    ];
    let body = format!(
        r#"{{"total_count":10,"workflow_runs":[{}]}}"#,
        runs.join(",")
    );
    let t = Routed::new().route("/repos/acme-corp/monorepo/actions/runs", 200, &body);
    let got = wizard::suggest_expected_workflows(
        &gh_client(t.clone()),
        &ProjectRef::Path("acme-corp/monorepo".into()),
        "main",
        &["push".to_string()],
    )
    .await
    .unwrap();
    assert_eq!(got.commits, 3, "c0 is the fourth commit and is not read");
    let seen: Vec<(&str, usize)> = got
        .workflows
        .iter()
        .map(|w| (w.file.as_str(), w.seen_in))
        .collect();
    assert_eq!(
        seen,
        [("ci.yml", 3), ("release.yml", 3), ("docs.yml", 1)],
        "a ref suffix is not a file name"
    );
    let asked = t.seen();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(
        asked[0].contains("branch=main") && asked[0].contains("event=push"),
        "{asked:?}"
    );
}

/// A full page (30 runs) may stop in the middle of its oldest commit's runs,
/// so that commit is not counted: its list could be short (Seer, #84).
#[tokio::test]
async fn a_full_page_drops_the_commit_it_ends_in() {
    let run = |id: u64, sha: &str, file: &str| {
        format!(
            r#"{{"id":{id},"head_sha":"{sha}","head_branch":"main","status":"completed",
                "conclusion":"success","event":"push","path":".github/workflows/{file}"}}"#
        )
    };
    // c2 ran 28 workflows, c1 two of its three: the page is full at 30.
    let mut runs: Vec<String> = (0..28)
        .map(|i| run(100 - i, "c2", &format!("w{i:02}.yml")))
        .collect();
    runs.push(run(50, "c1", "w00.yml"));
    runs.push(run(49, "c1", "w01.yml"));
    let body = format!(
        r#"{{"total_count":40,"workflow_runs":[{}]}}"#,
        runs.join(",")
    );
    let t = Routed::new().route("/repos/acme-corp/monorepo/actions/runs", 200, &body);
    let got = wizard::suggest_expected_workflows(
        &gh_client(t.clone()),
        &ProjectRef::Path("acme-corp/monorepo".into()),
        "main",
        &["push".to_string()],
    )
    .await
    .unwrap();
    assert_eq!(got.commits, 1, "c1 ends the full page and is dropped");
    assert!(
        got.workflows.iter().all(|w| w.seen_in == 1),
        "{:?}",
        got.workflows
    );
    assert_eq!(got.workflows.len(), 28);

    // The same two commits on a page that is not full: both count.
    let body = format!(
        r#"{{"total_count":29,"workflow_runs":[{}]}}"#,
        runs[1..].join(",")
    );
    let t = Routed::new().route("/repos/acme-corp/monorepo/actions/runs", 200, &body);
    let got = wizard::suggest_expected_workflows(
        &gh_client(t.clone()),
        &ProjectRef::Path("acme-corp/monorepo".into()),
        "main",
        &["push".to_string()],
    )
    .await
    .unwrap();
    assert_eq!(got.commits, 2);
}

/// GitLab has no workflows: nothing is asked and nothing is suggested.
#[tokio::test]
async fn a_gitlab_project_gets_no_expect_suggestions_and_no_request() {
    let t = Routed::new();
    let got = wizard::suggest_expected_workflows(
        &client(t.clone()),
        &ProjectRef::Id(42),
        "main",
        &["push".to_string()],
    )
    .await
    .unwrap();
    assert_eq!(got.commits, 0);
    assert!(got.workflows.is_empty());
    assert!(t.seen().is_empty());
}

// ---------------------------------------------------------------------------
// The answers the tests above do not reach
// ---------------------------------------------------------------------------

/// A project token whose bot name carries no id still says what it is, and a
/// token GitLab reports inactive is warned about.
#[tokio::test]
async fn a_project_token_with_no_id_in_its_name_and_an_inactive_token_are_warned_about() {
    let bot = r#"{"id":2,"username":"project__bot","name":"bot","bot":true}"#;
    let t = Routed::new().route("/user", 200, bot).route(
        "/personal_access_tokens/self",
        200,
        r#"{"id":9,"name":"b","scopes":["read_api"],"expires_at":null,"active":false}"#,
    );
    let id = wizard::test_connection(&client(t), Provider::Gitlab)
        .await
        .unwrap();
    assert_eq!(id.token, TokenKind::Project { project_id: None });
    assert!(
        id.warnings
            .iter()
            .any(|w| w.contains("type the project id or path")),
        "{:?}",
        id.warnings
    );
    assert!(
        id.warnings
            .iter()
            .any(|w| w == "GitLab reports this token as inactive."),
        "{:?}",
        id.warnings
    );
}

/// On GitHub a token that reads one repository is told to type it as owner/repo.
#[tokio::test]
async fn a_github_token_for_one_repository_is_told_to_type_owner_slash_repo() {
    let listing = wizard::list_projects(
        &gh_client(Routed::new()),
        Provider::Github,
        &TokenKind::Project { project_id: None },
        None,
    )
    .await
    .unwrap();
    match listing {
        ProjectListing::TypeIdOrPath { reason, .. } => {
            assert!(reason.contains("owner/repo"), "{reason}")
        }
        other => panic!("expected type-it, got {other:?}"),
    }
}

/// The one-click list needs an instance it can name the projects by.
#[tokio::test]
async fn the_one_click_list_refuses_a_base_url_that_is_not_an_instance() {
    let err = wizard::recent_projects(
        &client(Routed::new()),
        Provider::Gitlab,
        &TokenKind::Personal,
        "gitlab.com",
    )
    .await
    .unwrap_err();
    match err {
        WizardError::Input(issue) => {
            assert_eq!(issue.step, WizardStep::Account);
            assert_eq!(issue.field, "base_url");
        }
        other => panic!("expected an input error, got {other:?}"),
    }
}

/// The deploy step on the pipelines and children the tests above do not
/// record: no push to learn from, a jobs or bridges read that fails, a trigger
/// with no child, a child in the parent's own project, and a child read that
/// fails at the first level (the step's error) or deeper (that branch unread).
mod deploy_step_edges {
    use super::*;

    const ONE_JOB: &str = r#"[{"id":1,"name":"deploy","stage":"deploy","status":"success"}]"#;

    fn suggest(t: &Arc<Routed>) -> Result<wizard::MarkerSuggestions, WizardError> {
        futures_executor(wizard::suggest_deploy_markers(
            &client(t.clone()),
            &ProjectRef::Id(1),
            "main",
            None,
        ))
    }

    fn futures_executor<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn with_no_push_the_newest_non_schedule_pipeline_is_read() {
        let t = Routed::new()
            .route(
                "/projects/1/pipelines?",
                200,
                r#"[{"id":30,"status":"success","source":"schedule"},{"id":20,"status":"success","source":"web"}]"#,
            )
            .route("/projects/1/pipelines/20/jobs", 200, ONE_JOB)
            .route("/projects/1/pipelines/20/bridges", 200, "[]");
        assert_eq!(suggest(&t).unwrap().pipeline_id, Some(20));
    }

    #[test]
    fn a_jobs_or_bridges_read_that_fails_is_the_steps_error() {
        let pipelines = r#"[{"id":10,"status":"success","source":"push"}]"#;
        let jobs_fail = Routed::new()
            .route("/projects/1/pipelines?", 200, pipelines)
            .route("/projects/1/pipelines/10/jobs", 500, "{}");
        assert!(matches!(suggest(&jobs_fail), Err(WizardError::Client(_))));
        let bridges_fail = Routed::new()
            .route("/projects/1/pipelines?", 200, pipelines)
            .route("/projects/1/pipelines/10/jobs", 200, ONE_JOB)
            .route("/projects/1/pipelines/10/bridges", 500, "{}");
        assert!(matches!(
            suggest(&bridges_fail),
            Err(WizardError::Client(_))
        ));
    }

    fn walk(child_status: u16, grandchild_status: u16) -> Arc<Routed> {
        Routed::new()
            .route("/projects/1/pipelines?", 200, r#"[{"id":10,"status":"success","source":"push"}]"#)
            .route("/projects/1/pipelines/10/jobs", 200, ONE_JOB)
            // A trigger that never created a child, and one whose child is in
            // this project (no project_id on the downstream pipeline).
            .route(
                "/projects/1/pipelines/10/bridges",
                200,
                r#"[{"id":2,"name":"trigger:none","status":"failed"},
                    {"id":3,"name":"trigger:release","status":"success",
                     "downstream_pipeline":{"id":20,"status":"success"}}]"#,
            )
            .route("/projects/1/pipelines/20/jobs", child_status, r#"[{"id":4,"name":"publish","stage":"release","status":"success"}]"#)
            .route(
                "/projects/1/pipelines/20/bridges",
                200,
                r#"[{"id":5,"name":"trigger:eu","status":"success","downstream_pipeline":{"id":30,"project_id":1,"status":"success"}}]"#,
            )
            .route("/projects/1/pipelines/30/jobs", grandchild_status, "[]")
            .route("/projects/1/pipelines/30/bridges", 200, "[]")
    }

    #[test]
    fn a_child_read_that_fails_at_the_first_level_is_the_steps_error() {
        let t = walk(500, 200);
        assert!(matches!(suggest(&t), Err(WizardError::Client(_))));
        assert!(
            t.seen()
                .iter()
                .any(|p| p.starts_with("/projects/1/pipelines/20/jobs")),
            "{:?}",
            t.seen()
        );
    }

    #[test]
    fn a_grandchild_read_that_fails_leaves_only_that_branch_unread() {
        let got = suggest(&walk(200, 500)).unwrap();
        assert_eq!(got.unread_children, ["trigger:release / trigger:eu"]);
        let names: Vec<&str> = got.suggestions.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"publish"), "{names:?}");
    }
}

/// A name seen first at a lower score is replaced by its better showing.
#[test]
fn a_name_seen_first_at_its_worse_is_offered_at_its_best() {
    let failed = [job("deploy:prod", "deploy", "failed")];
    let passed = [job("deploy:prod", "deploy", "success")];
    let ranked = wizard::rank_deploy_markers(&[
        MarkerScope {
            label: "",
            jobs: &failed,
        },
        MarkerScope {
            label: "trigger:web",
            jobs: &passed,
        },
    ]);
    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0].status, "success");
    assert_eq!(ranked[0].pipeline, "trigger:web");
}

/// With two events to follow, the runs are not narrowed to one, and a refused
/// read is the step's error naming the repository.
#[tokio::test]
async fn expect_suggestions_are_not_narrowed_for_two_events_and_a_refusal_is_an_error() {
    let t = Routed::new().route(
        "/repos/acme-corp/monorepo/actions/runs",
        200,
        r#"{"total_count":0,"workflow_runs":[]}"#,
    );
    let sources = ["push".to_string(), "schedule".to_string()];
    let repo = ProjectRef::Path("acme-corp/monorepo".into());
    wizard::suggest_expected_workflows(&gh_client(t.clone()), &repo, "main", &sources)
        .await
        .unwrap();
    assert!(
        t.seen().iter().all(|p| !p.contains("event=")),
        "{:?}",
        t.seen()
    );

    let refused = Routed::new().route("/repos/acme-corp/monorepo/actions/runs", 500, "{}");
    let err = wizard::suggest_expected_workflows(&gh_client(refused), &repo, "main", &sources)
        .await
        .unwrap_err();
    assert!(matches!(err, WizardError::Client(_)), "{err}");
}

#[test]
fn a_watch_id_folds_every_run_of_punctuation_into_one_dash() {
    assert_eq!(
        wizard::suggest_watch_id("acme/web.app", "feat//x..y"),
        "web-app-feat-x-y"
    );
}

/// A file the wizard is asked to edit that does not hold: a value of the
/// wrong type (fatal on load) and a watch that does not validate are both
/// refused as invalid, with the loader's own words.
#[test]
fn an_existing_file_that_would_not_load_is_refused_as_invalid() {
    let wrong_type = "[log]\nlevel = 5\n";
    match wizard::build_config(&answers(), Some(wrong_type)) {
        Err(WizardError::Invalid(d)) => assert_eq!(d.len(), 1),
        other => panic!("expected invalid, got {other:?}"),
    }
    let bad_watch = "[accounts.other]\ntoken = { env = \"T\" }\n[[watches]]\nid = \" \"\naccount = \"other\"\nproject = 1\n";
    match wizard::build_config(&answers(), Some(bad_watch)) {
        Err(WizardError::Invalid(d)) => {
            assert!(d.iter().any(|x| x.message.contains("id is empty")), "{d:?}")
        }
        other => panic!("expected invalid, got {other:?}"),
    }
}

/// The same project and branch listed twice in one-click answers is one watch.
#[test]
fn a_one_click_project_listed_twice_is_one_watch() {
    let q = wizard::QuickWatch {
        project: ProjectRef::Id(7),
        path: "acme/web".into(),
        ref_name: "main".into(),
        deploy_markers: Vec::new(),
        listed_by: wizard::ListedBy {
            provider: Provider::Gitlab,
            origin: "https://gitlab.com".into(),
        },
    };
    let a = WizardAnswers {
        project: None,
        watches: vec![q.clone(), q],
        ..answers()
    };
    let built = wizard::build_config(&a, None).unwrap();
    let c = load(&built.toml);
    assert_eq!(
        c.watches
            .iter()
            .filter(|w| w.project == ProjectRef::Id(7))
            .count(),
        1,
        "{}",
        built.toml
    );
}

/// Re-running for an existing watch with a different numeric project
/// rewrites the project as a number, and with no notification answers
/// leaves the watch's notifications as the file had them.
#[test]
fn re_running_with_a_new_numeric_project_and_no_notify_answers() {
    let example = support::example_config_raw();
    let before = load(&example);
    let changed = WizardAnswers {
        project: Some(ProjectRef::Id(999)),
        watch_id: "main-push".into(),
        notify: None,
        ..answers()
    };
    let built = wizard::build_config(&changed, Some(&example)).unwrap();
    let after = load(&built.toml);
    let watch = |c: &config::Config| {
        c.watches
            .iter()
            .find(|w| w.id == "main-push")
            .cloned()
            .expect("main-push")
    };
    assert_eq!(watch(&after).project, ProjectRef::Id(999));
    assert!(built.toml.contains("project = 999"), "{}", built.toml);
    assert_eq!(
        serde_json::to_value(&watch(&after).notify).unwrap(),
        serde_json::to_value(&watch(&before).notify).unwrap()
    );
}

/// One project ticked twice over a file that already follows it is reported
/// as already watched once.
#[test]
fn a_project_already_followed_and_ticked_twice_is_reported_once() {
    let first = wizard::build_config(&quick_answers(vec![quick(11, "g/web", None)]), None).unwrap();
    let again = wizard::build_config(
        &quick_answers(vec![quick(11, "g/web", None), quick(11, "g/web", None)]),
        Some(&first.toml),
    )
    .unwrap();
    assert_eq!(again.already_watched, ["web-main"]);
}

/// The real probe answers for an entry nobody wrote: no entry, or the
/// platform tool's own complaint, and never a panic.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn the_system_keyring_probe_answers_for_an_entry_that_does_not_exist() {
    use bridgewatch_core::wizard::KeyringProbe as _;
    let answer = wizard::SystemKeyringProbe.exists("bridgewatch-test-no-such-entry", "nobody");
    assert!(!matches!(answer, Ok(true)), "{answer:?}");
}

/// A file that writes its watches as an inline array (`watches = []`)
/// cannot take a new `[[watches]]` table, and says so.
#[test]
fn a_file_with_an_inline_watches_array_cannot_take_a_new_watch() {
    // Before the first table header, so `watches` is a top-level key.
    let raw = "watches = []\n[accounts.gitlab]\ntoken = { env = \"T\" }\n";
    let error = wizard::build_config(&answers(), Some(raw)).unwrap_err();
    assert!(matches!(error, wizard::WizardError::Edit(_)), "{error:?}");
}
