//! SSO brokering contract against a loopback HTTP fixture. No external network.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use apprewrite_core::api::{
    GET_CARD_INFO, GET_IPL_CLASSES, GET_OAL_CLASSES, GET_REQUEST_DOMAIN, GET_USER_SCHEDULE,
    HOME_UNREAD_REMINDER, LOGOUT, LOGOUT_MOBILE, SYNC_STUDENT_TESTS, WEB_SESSION_NAME_PLACEHOLDER,
};
use apprewrite_core::catalogue;
use apprewrite_core::sso::{
    DO_LOGIN_MOBILE, GET_TOKEN, LOGIN_VIEW, UNIFIED_LOGIN_URL, UNIFIED_LOGOUT_URL,
};
use apprewrite_core::{ApiClient, Error};
use serde_json::{Value, json};

#[derive(Clone)]
struct FixtureResponse {
    data: Value,
    set_cookies: Vec<String>,
    exception: Option<Value>,
}

impl FixtureResponse {
    fn data(data: Value) -> Self {
        Self {
            data,
            set_cookies: Vec::new(),
            exception: None,
        }
    }

    fn with_cookie(mut self, cookie: &str) -> Self {
        self.set_cookies.push(cookie.to_owned());
        self
    }

    fn with_exception(mut self, exception: Value) -> Self {
        self.exception = Some(exception);
        self
    }
}

#[derive(Debug, Clone)]
struct Recorded {
    path: String,
    body: Value,
    cookie: Option<String>,
    csrf: Option<String>,
    referer: Option<String>,
    client_env: Option<String>,
}

/// Synchronous HTTP fixture; each response closes its connection, so reqwest
/// opens a fresh one per request and assertions can rely on exact order.
struct Fixture {
    base: String,
    requests: Arc<Mutex<Vec<Recorded>>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Fixture {
    fn new(responder: impl Fn(&str) -> FixtureResponse + Send + Sync + 'static) -> Self {
        Self::new_with_body(move |path, _body| responder(path))
    }

    fn new_with_body(
        responder: impl Fn(&str, &Value) -> FixtureResponse + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker_requests = requests.clone();
        let worker = thread::spawn(move || {
            while !worker_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // Windows: accepted sockets inherit the listener's
                        // non-blocking flag, so bytes not yet arrived surface as
                        // WouldBlock and would drop the connection. Force blocking
                        // reads; the read timeout still bounds a stalled client.
                        if stream.set_nonblocking(false).is_err() {
                            continue;
                        }
                        let Some((path, body, cookie, csrf, referer, client_env)) =
                            read_request(&mut stream)
                        else {
                            continue;
                        };
                        let response = responder(&path, &body);
                        worker_requests.lock().unwrap().push(Recorded {
                            path,
                            body,
                            cookie,
                            csrf,
                            referer,
                            client_env,
                        });
                        write_response(&mut stream, &response);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(error) => {
                        // A reset or interruption while accepting is transient
                        // under parallel fixtures; it must not tear this fixture down.
                        if error.kind() == std::io::ErrorKind::Interrupted
                            || error.kind() == std::io::ErrorKind::ConnectionAborted
                            || error.kind() == std::io::ErrorKind::ConnectionReset
                        {
                            continue;
                        }
                        break;
                    }
                }
            }
        });
        Self {
            base: format!("http://{address}/NPGo/"),
            requests,
            stop,
            worker: Some(worker),
        }
    }

    fn client(&self) -> ApiClient {
        ApiClient::new(&self.base).unwrap()
    }

    fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

type RecordedRequest = (
    String,
    Value,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn read_request(stream: &mut TcpStream) -> Option<RecordedRequest> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            break position + 4;
        }
    };
    let header = String::from_utf8_lossy(&buffer[..header_end]);
    let mut lines = header.lines();
    let path = lines.next()?.split_whitespace().nth(1)?.to_owned();
    let mut content_length = 0usize;
    let mut cookie = None;
    let mut csrf = None;
    let mut referer = None;
    let mut client_env = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            content_length = value.parse().ok()?;
        } else if name.eq_ignore_ascii_case("cookie") {
            cookie = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("x-csrftoken") {
            csrf = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("referer") {
            referer = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("outsystems-client-env") {
            client_env = Some(value.to_owned());
        }
    }
    while buffer.len() < header_end + content_length {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let body = serde_json::from_slice(&buffer[header_end..header_end + content_length])
        .unwrap_or(Value::Null);
    Some((path, body, cookie, csrf, referer, client_env))
}

fn write_response(stream: &mut TcpStream, response: &FixtureResponse) {
    let mut envelope = json!({ "data": response.data });
    if let Some(exception) = &response.exception {
        envelope["exception"] = exception.clone();
    }
    let json = envelope.to_string();
    let mut headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=UTF-8\r\nContent-Length: {}\r\nConnection: close\r\n",
        json.len()
    );
    for cookie in &response.set_cookies {
        headers.push_str(&format!("Set-Cookie: {cookie}\r\n"));
    }
    headers.push_str("\r\n");
    let _ = stream.write_all(headers.as_bytes());
    let _ = stream.write_all(json.as_bytes());
    let _ = stream.flush();
}

fn action_at(fixture: &Fixture, path: &str) -> Recorded {
    fixture
        .requests()
        .into_iter()
        .find(|request| request.path.ends_with(path))
        .unwrap_or_else(|| panic!("no request to {path}"))
}

fn assert_envelope(request: &Recorded, path: &str, expected_view: &str) {
    let action = catalogue::find(path).unwrap_or_else(|| panic!("unknown action {path}"));
    assert_ne!(expected_view, "*", "tests must assert a concrete view");
    assert_eq!(request.body["viewName"], expected_view);
    if action.view_name != "*" {
        assert_eq!(expected_view, action.view_name);
    }
    assert_eq!(
        request.body["versionInfo"]["apiVersion"],
        action.api_version
    );
    assert_eq!(
        request.body["versionInfo"]["moduleVersion"],
        catalogue::MODULE_VERSION_TOKEN
    );
}

#[tokio::test]
async fn server_action_envelopes_and_inputs() {
    let fixture = Fixture::new(|path| {
        if path.ends_with(UNIFIED_LOGIN_URL) {
            FixtureResponse::data(json!({"Url": "https://login.example/authorize"}))
        } else if path.ends_with(GET_TOKEN) {
            FixtureResponse::data(json!({"Token": "tok-1"}))
        } else if path.ends_with(DO_LOGIN_MOBILE) {
            FixtureResponse::data(json!({}))
        } else {
            panic!("unexpected path {path}");
        }
    });
    let api = fixture.client();

    assert_eq!(
        api.unified_login_url("pkg://domain").await.unwrap(),
        "https://login.example/authorize"
    );
    assert_eq!(
        api.exchange_sso_response("code=abc&state=x").await.unwrap(),
        "tok-1"
    );
    api.login_mobile("tok-1").await.unwrap();

    let login = action_at(&fixture, UNIFIED_LOGIN_URL);
    assert_envelope(&login, UNIFIED_LOGIN_URL, LOGIN_VIEW);
    assert_eq!(
        login.body["inputParameters"],
        json!({"OriginalUrl": "pkg://domain", "ToolName": ""})
    );

    let token = action_at(&fixture, GET_TOKEN);
    assert_envelope(&token, GET_TOKEN, LOGIN_VIEW);
    assert_eq!(catalogue::find(GET_TOKEN).unwrap().view_name, "*");
    assert_eq!(
        token.body["inputParameters"],
        json!({"Response": "code=abc&state=x"})
    );

    let mobile = action_at(&fixture, DO_LOGIN_MOBILE);
    assert_envelope(&mobile, DO_LOGIN_MOBILE, LOGIN_VIEW);
    assert_eq!(mobile.body["inputParameters"], json!({"Token": "tok-1"}));
    assert_eq!(fixture.requests().len(), 3);
}

#[tokio::test]
async fn begin_sso_uses_path_callback_and_login_screen_referer() {
    // An absolute authorize URL (including its encoded query) is never rewritten.
    let absolute = "https://login.microsoftonline.com/cba9e115-3016-4462-a1ab-a565cba0cdf1/saml2?SAMLRequest=a%2Bb&state=%2Fx&state=a+b";
    let fixture = Fixture::new(move |path| {
        if path.ends_with(GET_REQUEST_DOMAIN) {
            FixtureResponse::data(json!({"Domain": "osapps.np.edu.sg"}))
        } else if path.ends_with(UNIFIED_LOGIN_URL) {
            FixtureResponse::data(json!({"Url": absolute}))
        } else {
            panic!("unexpected path {path}");
        }
    });
    let mut api = fixture.client();
    let expected_referer = api.base_url().join("NPGoLogin").unwrap().to_string();

    let flow = api.begin_sso("com.apprewrite.npgo").await.unwrap();
    assert_eq!(
        flow.callback_url,
        "com.apprewrite.npgo://osapps.np.edu.sg/NPGo/NPGoLogin"
    );
    assert_eq!(flow.authorize_url, absolute);

    let requests = fixture.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].path.ends_with(GET_REQUEST_DOMAIN));
    assert_eq!(requests[0].body["inputParameters"], json!({}));
    assert_envelope(&requests[0], GET_REQUEST_DOMAIN, LOGIN_VIEW);
    assert_eq!(
        requests[0].referer.as_deref(),
        Some(expected_referer.as_str())
    );
    assert!(requests[1].path.ends_with(UNIFIED_LOGIN_URL));
    assert_eq!(requests[1].body["viewName"], LOGIN_VIEW);
    assert_eq!(
        requests[1].body["inputParameters"],
        json!({
            "OriginalUrl": "com.apprewrite.npgo://osapps.np.edu.sg/NPGo/NPGoLogin",
            "ToolName": ""
        })
    );
    // The URL-minting XHR ran on the login screen, so it must send that screen
    // as Referer. No double slash in `.../NPGo/NPGoLogin`.
    assert_eq!(
        requests[1].referer.as_deref(),
        Some(expected_referer.as_str())
    );
    assert!(
        !requests[1]
            .referer
            .as_deref()
            .is_some_and(|r| r.contains("//NPGoLogin"))
    );
}

#[tokio::test]
async fn empty_domain_and_empty_package_fail_closed() {
    let fixture = Fixture::new(|_| FixtureResponse::data(json!({"Domain": "  "})));
    let mut api = fixture.client();
    assert!(matches!(
        api.begin_sso("pkg").await,
        Err(Error::Unverified(_))
    ));
    assert_eq!(fixture.requests().len(), 1);

    let fixture = Fixture::new(|_| FixtureResponse::data(json!({"Domain": "domain"})));
    let mut api = fixture.client();
    assert!(matches!(api.begin_sso("").await, Err(Error::Unverified(_))));
    assert_eq!(fixture.requests().len(), 1);
}

#[tokio::test]
async fn finish_sso_carries_raw_query_and_session_cookie() {
    let fixture = Fixture::new(|path| {
        if path.ends_with(GET_TOKEN) {
            FixtureResponse::data(json!({"Token": "session-token"}))
        } else if path.ends_with(DO_LOGIN_MOBILE) {
            FixtureResponse::data(json!({}))
                .with_cookie("nr2Users=session-42...crf=csrf-42; Path=/; HttpOnly")
        } else if path.ends_with("DataActionGetUserNameFromServer") {
            FixtureResponse::data(json!({"UserName": "Ada", "IsSAMLAuthConfigured": true}))
        } else {
            panic!("unexpected path {path}");
        }
    });
    let api = fixture.client();

    let user = api
        .finish_sso("com.apprewrite.npgo://osapps.np.edu.sg?code=a%20b&state=s%2B1&code=dup")
        .await
        .unwrap();
    assert_eq!(user.user_name, "Ada");
    assert!(user.is_saml_auth_configured);

    let requests = fixture.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[0].path.ends_with(GET_TOKEN));
    assert_eq!(requests[0].body["viewName"], LOGIN_VIEW);
    assert_eq!(
        requests[0].body["inputParameters"]["Response"],
        json!("code=a%20b&state=s%2B1&code=dup")
    );
    assert!(requests[1].path.ends_with(DO_LOGIN_MOBILE));
    assert_eq!(
        requests[1].body["inputParameters"]["Token"],
        json!("session-token")
    );
    assert!(
        requests[2]
            .path
            .ends_with("DataActionGetUserNameFromServer")
    );
    let cookie = requests[2].cookie.as_deref().unwrap_or_default();
    assert!(cookie.contains("nr2Users=session-42"), "{cookie}");
    assert!(cookie.contains("crf=csrf-42"), "{cookie}");
    assert_eq!(requests[2].csrf.as_deref(), Some("csrf-42"));
}

#[tokio::test]
async fn caller_cookie_header_is_sent_on_get_token() {
    let fixture = Fixture::new(|path| {
        assert!(path.ends_with(GET_TOKEN), "unexpected path {path}");
        FixtureResponse::data(json!({"Token": "tok-web"}))
    });
    let mut api = fixture.client();
    api.set_cookie_header("ASP.NET_SessionId=webview; crf=csrf-web");

    assert_eq!(
        api.exchange_sso_response("code=abc").await.unwrap(),
        "tok-web"
    );

    let token = action_at(&fixture, GET_TOKEN);
    assert_envelope(&token, GET_TOKEN, LOGIN_VIEW);
    assert_eq!(token.body["inputParameters"]["Response"], json!("code=abc"));
    assert_eq!(
        token.cookie.as_deref(),
        Some("ASP.NET_SessionId=webview; crf=csrf-web")
    );
    assert_eq!(token.csrf.as_deref(), Some("csrf-web"));
}

#[tokio::test]
async fn empty_callback_response_with_cookies_establishes_session() {
    let fixture = Fixture::new(|path| {
        if path.ends_with(GET_TOKEN) {
            FixtureResponse::data(json!({"Token": "tok-web"}))
        } else if path.ends_with(DO_LOGIN_MOBILE) {
            FixtureResponse::data(json!({}))
                .with_cookie("nr2Users=session-99...crf=csrf-99; Path=/; HttpOnly")
        } else if path.ends_with("DataActionGetUserNameFromServer") {
            FixtureResponse::data(
                json!({"UserName": "WebView Student", "IsSAMLAuthConfigured": true}),
            )
        } else {
            panic!("unexpected path {path}");
        }
    });
    let mut api = fixture.client();

    let user = api
        .finish_sso_with_cookie_header("ASP.NET_SessionId=webview; crf=csrf-web")
        .await
        .unwrap();
    assert_eq!(user.user_name, "WebView Student");

    let requests = fixture.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[0].path.ends_with(GET_TOKEN));
    assert_eq!(requests[0].body["inputParameters"]["Response"], json!(""));
    // The WebView header is authoritative for the whole finish: jar cookies
    // from the anonymous leg and from DoLoginMobile are never appended.
    let web = "ASP.NET_SessionId=webview; crf=csrf-web";
    for (index, request) in requests.iter().enumerate() {
        assert_eq!(request.cookie.as_deref(), Some(web), "request {index}");
        assert_eq!(request.csrf.as_deref(), Some("csrf-web"), "request {index}");
    }
}

#[tokio::test]
async fn adopt_web_session_is_offline_and_binds_cookie_and_csrf() {
    // "Login with email" already established the session, so adoption must not
    // mint, exchange, log in again or call the block aggregate; the WebView
    // header is the credential. The `crf` key itself is percent-encoded on the
    // wire (`crf%3D`); the token decodes exactly once.
    let header = "nr2Users=web-session...crf%3Dweb%2Bcsrf; ASP.NET_SessionId=x";
    let fixture = Fixture::new(|_| panic!("adoption must not send a request"));
    let mut api = fixture.client();

    let user = api.adopt_web_session(header).await.unwrap();
    assert_eq!(user.user_name, WEB_SESSION_NAME_PLACEHOLDER);
    assert!(!user.is_saml_auth_configured);
    assert!(fixture.requests().is_empty());
    assert_eq!(
        api.cookie_header_for(&api.base_url().clone()).as_deref(),
        Some(header)
    );
    assert_eq!(api.csrf_for(&api.base_url().clone()), "web+csrf");
    assert!(api.has_caller_cookie());
    assert_eq!(api.client_env(), "browser");
}

#[tokio::test]
async fn adopt_web_session_uses_caller_supplied_name_without_a_request() {
    let header = "nr2Users=web-session...crf=web%2Bcsrf; ASP.NET_SessionId=x";
    let fixture = Fixture::new(|_| panic!("adoption must not send a request"));
    let mut api = fixture.client();

    let user = api
        .adopt_web_session_with_name(header, "Web Student")
        .await
        .unwrap();
    assert_eq!(user.user_name, "Web Student");
    assert!(fixture.requests().is_empty());
}

#[tokio::test]
async fn module_server_actions_send_caller_screen_views_on_the_wire() {
    let fixture = Fixture::new(|path| {
        if path.ends_with("ActionGetUserSchedule") {
            FixtureResponse::data(json!({"List": []}))
        } else if path.ends_with(GET_CARD_INFO) || path.ends_with("ActionSyncModuleList_PL") {
            FixtureResponse::data(json!({}))
        } else {
            panic!("unexpected path {path}");
        }
    });
    let api = fixture.client();

    api.server_action(GET_USER_SCHEDULE, json!({}))
        .await
        .unwrap();
    api.server_action(GET_CARD_INFO, json!({})).await.unwrap();
    api.server_action("screenservices/NPGo/ActionSyncModuleList_PL", json!({}))
        .await
        .unwrap();

    let requests = fixture.requests();
    assert_eq!(requests.len(), 3);
    let views: Vec<&str> = requests
        .iter()
        .map(|r| r.body["viewName"].as_str().unwrap())
        .collect();
    assert_eq!(
        views,
        ["MainFlow.Home", "MainFlow.Home", "MainFlow.ModulesList"]
    );
    assert!(requests[0].path.ends_with(GET_USER_SCHEDULE));
    assert!(requests[1].path.ends_with(GET_CARD_INFO));
}

#[tokio::test]
async fn home_schedule_typed_call_uses_main_flow_home() {
    let fixture = Fixture::new(|path| {
        assert!(path.ends_with("ActionGetUserSchedule"));
        FixtureResponse::data(json!({"List": []}))
    });
    let api = fixture.client();

    api.user_schedule().await.unwrap();
    assert_eq!(fixture.requests()[0].body["viewName"], "MainFlow.Home");
    assert_eq!(fixture.requests()[0].client_env.as_deref(), None);
}

#[tokio::test]
async fn only_manifest_gets_send_client_env() {
    let fixture = Fixture::new(|path| {
        assert!(
            path.contains("moduleversioninfo") || path.contains("moduleinfo"),
            "unexpected path {path}"
        );
        FixtureResponse::data(json!({"versionToken": "xVv+1w0NBS0kTm_VQjwPYA"}))
    });
    let api = fixture.client();

    api.fetch_latest_version().await.unwrap();
    api.fetch_manifest().await.unwrap();
    let requests = fixture.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request.client_env.as_deref(), Some("native"));
    }
}

#[tokio::test]
async fn home_refresh_matches_the_captured_browser_wire_shape() {
    let header = "nr2Users=web-session...crf=web%2Bcsrf; ASP.NET_SessionId=x";
    let fixture = Fixture::new(|path| {
        if path.ends_with("ActionGetFinishDateTimeAndName") {
            FixtureResponse::data(json!({
                "FinishDateTime": "2026-11-25T08:00:00",
                "Name": ""
            }))
        } else if path.ends_with(GET_CARD_INFO) {
            FixtureResponse::data(json!({
                "StudentInfo": {},
                "CurrentDateTime": "2026-11-25T08:00:00"
            }))
        } else if path.ends_with(HOME_UNREAD_REMINDER) {
            FixtureResponse::data(json!({
                "NotificationRecord": {
                    "NotificationTypeLabel": "Reminder",
                    "NotificationId": "0",
                    "IsBlockedNPGo": false,
                    "ShowPopup": false,
                    "HasUnreadNotification": false
                }
            }))
        } else if path.ends_with(GET_USER_SCHEDULE) {
            FixtureResponse::data(json!({
                "List": {
                    "List": [{
                        "PrimaryKey": "p1",
                        "Subject": "DIGITAL FORENSICS",
                        "Location": "LT1",
                        "StartTime": "2026-11-27T06:00Z",
                        "EndTime": "2026-11-27T07:00Z",
                        "ClassTypeId": 1,
                        "ClassTypeLabel": "Lecture",
                        "SeatNo": "S1"
                    }]
                },
                "CurrentDateTime": "2026-11-25T08:00:00Z"
            }))
        } else {
            panic!("unexpected Home call {path}");
        }
    });
    let mut api = fixture.client();
    api.adopt_web_session(header).await.unwrap();

    let refresh = api.home_refresh().await.unwrap();
    assert_eq!(refresh.reminder.notification_id, 0);
    assert_eq!(refresh.schedule.len(), 1);
    assert_eq!(refresh.schedule[0].subject, "DIGITAL FORENSICS");
    assert_eq!(refresh.schedule[0].start_time, "2026-11-27T06:00Z");

    let requests = fixture.requests();
    assert_eq!(requests.len(), 4);
    assert!(requests[0].path.ends_with("ActionGetFinishDateTimeAndName"));
    assert!(requests[1].path.ends_with(GET_CARD_INFO));
    assert!(requests[2].path.ends_with(HOME_UNREAD_REMINDER));
    assert!(requests[3].path.ends_with(GET_USER_SCHEDULE));
    for request in &requests {
        assert!(
            request.client_env.is_none(),
            "captured screen services never send OutSystems-client-env"
        );
        assert!(request.csrf.is_some());
        assert_eq!(request.body["viewName"], "MainFlow.Home");
    }

    assert_eq!(
        requests[0].body["inputParameters"],
        json!({"isFetchName": false})
    );
    assert!(requests[0].body.get("screenData").is_none());
    let variables = &requests[2].body["screenData"]["variables"];
    let selected = variables["SelectedDate"].as_str().unwrap();
    assert_eq!(
        selected.len(),
        10,
        "SelectedDate must be YYYY-MM-DD: {selected}"
    );
    assert_eq!(variables["ShowReminderPopup"], false);
    assert_eq!(variables["FilteredList"]["List"], json!([]));
    assert_eq!(
        variables["FilteredList"]["EmptyListItem"],
        json!({
            "PrimaryKey": "",
            "Subject": "",
            "Location": "",
            "StartTime": "1900-01-01T00:00:00",
            "EndTime": "1900-01-01T00:00:00",
            "ClassTypeId": 0,
            "ClassTypeLabel": "",
            "SeatNo": "",
        })
    );
    assert!(requests[2].body.get("inputParameters").is_none());
    let schedule = &requests[3];
    assert_eq!(
        schedule.body["versionInfo"]["apiVersion"],
        "ItBACYc8LDXUvDHRa3A8oA"
    );
    assert_eq!(schedule.body["inputParameters"], json!({}));
    assert!(schedule.body.get("screenData").is_none());
}

#[tokio::test]
async fn session_probe_validates_with_roles_and_schedule_not_user_info() {
    let fixture = Fixture::new(|path| {
        if path.contains("moduleservices/roles") {
            FixtureResponse::data(json!({"rolesInfo": "student-role-key"}))
        } else if path.ends_with(GET_USER_SCHEDULE) {
            FixtureResponse::data(json!({
                "List": {"List": [{
                    "PrimaryKey": "p1", "Subject": "DIGITAL FORENSICS",
                    "StartTime": "2026-11-27T06:00Z", "EndTime": "2026-11-27T07:00Z",
                    "ClassTypeId": 1, "ClassTypeLabel": "Lecture"
                }]},
                "CurrentDateTime": "2026-11-25T08:00:00Z"
            }))
        } else {
            panic!("unexpected validation path {path}");
        }
    });
    let cookie = "nr2Users=imported...crf%3Dtoken";

    let info = apprewrite_core::validate_session(&fixture.base, cookie, None)
        .await
        .unwrap();
    assert!(info.user_name.contains("class(es) loaded"));
    let requests = fixture.requests();
    let paths: Vec<&str> = requests.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths.len(), 2);
    assert!(paths[0].contains("moduleservices/roles"));
    assert!(paths[1].ends_with(GET_USER_SCHEDULE));
    assert!(
        !paths
            .iter()
            .any(|p| p.contains("DataActionGetUserNameFromServer")),
        "the block aggregate must never gate session validation"
    );
}

#[tokio::test]
async fn user_schedule_maps_captured_class_info_list_without_a_role_error() {
    let fixture = Fixture::new(|path| {
        assert!(path.ends_with(GET_USER_SCHEDULE));
        FixtureResponse::data(json!({
            "List": {
                "List": [
                    {
                        "PrimaryKey": "pk-1",
                        "Subject": "DIGITAL FORENSICS",
                        "Location": "LT1",
                        "StartTime": "2026-11-27T06:00Z",
                        "EndTime": "2026-11-27T07:00Z",
                        "ClassTypeId": 1,
                        "ClassTypeLabel": "Lecture",
                        "SeatNo": "S1"
                    },
                    {
                        "PrimaryKey": "pk-2",
                        "Subject": "CYBER OPS & THREAT INTEL",
                        "Location": "LT2",
                        "StartTime": "2026-11-27T01:00Z",
                        "EndTime": "2026-11-27T02:00Z",
                        "ClassTypeId": 1,
                        "ClassTypeLabel": "Lecture",
                        "SeatNo": "S2"
                    }
                ],
                "EmptyListItem": {
                    "PrimaryKey": "", "Subject": "", "Location": "",
                    "StartTime": "1900-01-01T00:00:00", "EndTime": "1900-01-01T00:00:00",
                    "ClassTypeId": 0, "ClassTypeLabel": "", "SeatNo": ""
                }
            },
            "CurrentDateTime": "2026-11-25T08:00:00Z"
        }))
    });
    let api = fixture.client();

    let classes = api.user_schedule().await.unwrap();
    assert_eq!(classes.len(), 2);
    assert_eq!(classes[0].primary_key, "pk-1");
    assert_eq!(classes[0].subject, "DIGITAL FORENSICS");
    assert_eq!(classes[0].start_time, "2026-11-27T06:00Z");
    assert_eq!(classes[1].subject, "CYBER OPS & THREAT INTEL");
    let request = &fixture.requests()[0];
    assert_eq!(request.body["viewName"], "MainFlow.Home");
    assert_eq!(
        request.body["versionInfo"]["apiVersion"],
        "ItBACYc8LDXUvDHRa3A8oA"
    );
    assert_eq!(request.body["inputParameters"], json!({}));
    assert_eq!(request.client_env.as_deref(), None);
}

#[tokio::test]
async fn timetable_server_actions_use_main_flow_timetable() {
    let fixture = Fixture::new(|path| {
        assert!(
            path.ends_with(GET_IPL_CLASSES)
                || path.ends_with(GET_OAL_CLASSES)
                || path.ends_with(SYNC_STUDENT_TESTS)
        );
        FixtureResponse::data(json!({}))
    });
    let api = fixture.client();

    for action in [GET_IPL_CLASSES, GET_OAL_CLASSES, SYNC_STUDENT_TESTS] {
        api.server_action(action, json!({})).await.unwrap();
    }
    for request in fixture.requests() {
        assert_eq!(request.body["viewName"], "MainFlow.Timetable");
    }
}

#[tokio::test]
async fn role_error_is_surfaced_with_role_name_and_roles_are_diagnosed() {
    let fixture = Fixture::new(|path| {
        if path.contains("moduleservices/roles") {
            return FixtureResponse::data(json!({"rolesInfo": ""}));
        }
        assert!(path.ends_with("ActionGetUserSchedule"));
        FixtureResponse::data(json!({})).with_exception(json!({
            "name": "ServerException",
            "message": "Support_AppSubmission role required",
        }))
    });
    let api = fixture.client();

    let err = api.user_schedule().await.unwrap_err();
    assert!(
        matches!(&err, Error::Server { message, .. } if message.contains("Support_AppSubmission role required")),
        "unexpected error: {err}"
    );
    let requests = fixture.requests();
    assert_eq!(
        requests.len(),
        2,
        "role error must trigger one roles diagnostic"
    );
    assert!(requests[0].path.ends_with("ActionGetUserSchedule"));
    assert_eq!(requests[0].client_env.as_deref(), None);
    assert!(requests[1].path.contains("moduleservices/roles"));
    assert_eq!(requests[1].client_env.as_deref(), None);
}

#[tokio::test]
async fn adopted_web_session_omits_client_env_on_screen_services() {
    let header = "nr2Users=web-session...crf=web%2Bcsrf; ASP.NET_SessionId=x";
    let fixture = Fixture::new(|path| {
        assert!(path.ends_with("ActionGetUserSchedule"));
        FixtureResponse::data(json!({"List": []}))
    });
    let mut api = fixture.client();
    api.adopt_web_session(header).await.unwrap();

    api.user_schedule().await.unwrap();
    assert_eq!(fixture.requests()[0].client_env.as_deref(), None);
}

#[tokio::test]
async fn unmapped_wildcard_action_fails_closed() {
    let fixture = Fixture::new(|_| panic!("unmapped wildcard must not reach the server"));
    let api = fixture.client();

    assert!(matches!(
        api.server_action(LOGOUT, json!({})).await,
        Err(Error::Unverified(_))
    ));
    assert!(fixture.requests().is_empty());
}

#[tokio::test]
async fn screen_scoped_home_data_action_uses_its_concrete_view() {
    let fixture = Fixture::new(|path| {
        assert!(path.ends_with("DataActionGetUnreadNotificationForReminder"));
        FixtureResponse::data(json!({
            "NotificationRecord": {
                "NotificationTypeLabel": "Reminder",
                "NotificationId": 7
            }
        }))
    });
    let api = fixture.client();

    api.home_unread_reminder().await.unwrap();
    let request = &fixture.requests()[0];
    assert_eq!(request.body["viewName"], "MainFlow.Home");
}

#[tokio::test]
async fn home_reminder_parses_live_string_and_number_ids_over_the_wire() {
    // Live envelope: `NotificationRecord.NotificationId` arrived as "0".
    for id in [json!("0"), json!(0)] {
        let fixture = Fixture::new(move |path| {
            assert!(path.ends_with("DataActionGetUnreadNotificationForReminder"));
            FixtureResponse::data(json!({
                "NotificationRecord": {
                    "NotificationTypeLabel": "Reminder",
                    "NotificationId": id.clone(),
                    "IsBlockedNPGo": false,
                    "ShowPopup": true,
                    "HasUnreadNotification": false
                }
            }))
        });
        let api = fixture.client();
        let reminder = api.home_unread_reminder().await.unwrap();
        assert_eq!(reminder.notification_id, 0);
        assert_eq!(fixture.requests()[0].body["viewName"], "MainFlow.Home");
    }
}

#[tokio::test]
async fn screen_scoped_sso_action_still_requires_the_login_view() {
    let fixture = Fixture::new(|path| {
        assert!(path.ends_with(GET_REQUEST_DOMAIN));
        FixtureResponse::data(json!({"Domain": "osapps.np.edu.sg"}))
    });
    let api = fixture.client();

    // Default/catalogue view is "*" but this action is an SSO exception.
    assert!(matches!(
        api.server_action(GET_REQUEST_DOMAIN, json!({})).await,
        Err(Error::Unverified(_))
    ));
    assert!(fixture.requests().is_empty());

    use apprewrite_core::sso::LOGIN_VIEW;
    api.server_action_in_view(LOGIN_VIEW, GET_REQUEST_DOMAIN, json!({}))
        .await
        .unwrap();
    let request = &fixture.requests()[0];
    assert_eq!(request.body["viewName"], LOGIN_VIEW);
}

#[tokio::test]
async fn adopt_web_session_fails_closed_without_a_session_cookie() {
    let fixture = Fixture::new(|_| panic!("no request expected"));
    let mut api = fixture.client();
    assert!(matches!(
        api.adopt_web_session("   ").await,
        Err(Error::Unverified(_))
    ));
    assert!(matches!(
        api.adopt_web_session("ASP.NET_SessionId=x; crf=csrf-1")
            .await,
        Err(Error::Unverified(_))
    ));
    assert!(fixture.requests().is_empty());
}

#[tokio::test]
async fn webview_cookie_header_is_exact_and_binds_csrf_after_anonymous_jar() {
    // BeginSso's anonymous request establishes an old jar cookie: this is the
    // live failure mode where duplicate nr2Users names reached GetToken.
    // OutSystems keeps `crf=` inside the nr2Users value; the runtime URL-decodes
    // that value before extracting the token for X-CSRFToken.
    let cookie_header = "nr2Users=web-user...crf=csrf%2Bweb; ASP.NET_SessionId=x";
    let fixture = Fixture::new(|path| {
        if path.ends_with(GET_REQUEST_DOMAIN) {
            FixtureResponse::data(json!({"Domain": "osapps.np.edu.sg"}))
                .with_cookie("nr2Users=anonymous-jar...crf=csrf-old; Path=/")
        } else if path.ends_with(UNIFIED_LOGIN_URL) {
            FixtureResponse::data(json!({"Url": "https://login.example/authorize"}))
        } else if path.ends_with(GET_TOKEN) {
            FixtureResponse::data(json!({"Token": "tok-web"}))
        } else {
            panic!("unexpected path {path}");
        }
    });
    let mut api = fixture.client();
    api.begin_sso("com.apprewrite.npgo").await.unwrap();
    api.set_cookie_header(cookie_header);

    assert_eq!(api.exchange_sso_response("").await.unwrap(), "tok-web");

    let token = action_at(&fixture, GET_TOKEN);
    assert_envelope(&token, GET_TOKEN, LOGIN_VIEW);
    assert_eq!(token.cookie.as_deref(), Some(cookie_header));
    assert_eq!(token.csrf.as_deref(), Some("csrf+web"));
    // The anonymous leg really did populate the jar with the old cookie.
    let login_url = action_at(&fixture, UNIFIED_LOGIN_URL);
    assert!(
        login_url
            .cookie
            .as_deref()
            .is_some_and(|c| c.contains("anonymous-jar"))
    );
}

#[tokio::test]
async fn unified_logout_url_passthrough() {
    let fixture = Fixture::new(|path| {
        assert!(path.ends_with(UNIFIED_LOGOUT_URL), "{path}");
        FixtureResponse::data(json!({"Url": "https://login.example/logout"}))
    });
    let api = fixture.client();

    let url = api.unified_logout_url("pkg://domain/logout").await.unwrap();
    assert_eq!(url, "https://login.example/logout");
    let request = action_at(&fixture, UNIFIED_LOGOUT_URL);
    assert_envelope(&request, UNIFIED_LOGOUT_URL, LOGIN_VIEW);
    assert_eq!(
        request.body["inputParameters"],
        json!({"OriginalUrl": "pkg://domain/logout"})
    );
}

#[tokio::test]
async fn empty_response_token_and_url_are_rejected() {
    let fixture = Fixture::new(|path| {
        if path.ends_with(GET_TOKEN) {
            FixtureResponse::data(json!({"Token": "   "}))
        } else if path.ends_with(UNIFIED_LOGOUT_URL) {
            FixtureResponse::data(json!({"Url": ""}))
        } else {
            panic!("unexpected path {path}");
        }
    });
    let api = fixture.client();
    assert!(matches!(
        api.exchange_sso_response("code=1").await,
        Err(Error::Unverified(_))
    ));
    assert!(matches!(
        api.exchange_sso_response("").await,
        Err(Error::Other(_))
    ));
    assert!(matches!(api.login_mobile("").await, Err(Error::Other(_))));
    assert!(matches!(
        api.unified_logout_url("pkg://domain").await,
        Err(Error::Unverified(_))
    ));
}

#[tokio::test]
async fn wildcard_and_blank_views_are_always_rejected() {
    assert_eq!(catalogue::find(GET_CARD_INFO).unwrap().view_name, "*");
    let fixture = Fixture::new(|_| FixtureResponse::data(json!({"ok": true})));
    let api = fixture.client();

    for bad_view in ["*", "  ", ""] {
        let error = api
            .server_action_in_view(bad_view, GET_CARD_INFO, json!({}))
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Unverified(_)), "{error}");
        assert!(error.to_string().contains("viewName"), "{error}");
    }
    assert!(
        fixture.requests().is_empty(),
        "a wildcard or blank view must fail before any request"
    );

    let value = api
        .server_action_in_view(LOGIN_VIEW, GET_CARD_INFO, json!({}))
        .await
        .unwrap();
    assert_eq!(value["ok"], true);
    let requests = fixture.requests();
    assert_eq!(requests.len(), 1);
    assert_envelope(&requests[0], GET_CARD_INFO, LOGIN_VIEW);
}

#[tokio::test]
async fn logout_sends_the_login_view_for_both_actions() {
    assert_eq!(catalogue::find(LOGOUT).unwrap().view_name, "*");
    assert_eq!(catalogue::find(LOGOUT_MOBILE).unwrap().view_name, "*");
    let fixture = Fixture::new(|path| {
        assert!(
            path.ends_with(LOGOUT) || path.ends_with(LOGOUT_MOBILE),
            "unexpected path {path}"
        );
        FixtureResponse::data(json!({}))
    });
    let api = fixture.client();

    api.logout().await.unwrap();

    let requests = fixture.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].path.ends_with(LOGOUT));
    assert!(requests[1].path.ends_with(LOGOUT_MOBILE));
    assert_envelope(&requests[0], LOGOUT, LOGIN_VIEW);
    assert_envelope(&requests[1], LOGOUT_MOBILE, LOGIN_VIEW);
}

#[tokio::test]
async fn relative_authorize_url_resolves_against_base_with_query_verbatim() {
    let query = "OriginalURL=com.apprewrite.npgo%3A%2F%2Fosapps.np.edu.sg&SAMLRequest=a%2Bb&state=%2Fx&state=a+b";
    let relative = format!("/Users/SAMLLogin.aspx?{query}");
    let fixture = Fixture::new(move |path| {
        if path.ends_with(GET_REQUEST_DOMAIN) {
            FixtureResponse::data(json!({"Domain": "osapps.np.edu.sg"}))
        } else if path.ends_with(UNIFIED_LOGIN_URL) {
            FixtureResponse::data(json!({"Url": relative}))
        } else {
            panic!("unexpected path {path}");
        }
    });
    let mut api = fixture.client();
    let base = api.base_url();
    let expected = format!(
        "{}://{}:{}/Users/SAMLLogin.aspx?{query}",
        base.scheme(),
        base.host_str().unwrap(),
        base.port().unwrap()
    );

    let flow = api.begin_sso("com.apprewrite.npgo").await.unwrap();
    assert_eq!(flow.authorize_url, expected);
    assert!(
        !flow.authorize_url.contains("/NPGo/Users"),
        "root-relative URL must replace the base path"
    );

    let direct = api.unified_login_url("callback://url").await.unwrap();
    assert_eq!(direct, expected);
    assert_eq!(fixture.requests().len(), 3);
    assert_envelope(&fixture.requests()[1], UNIFIED_LOGIN_URL, LOGIN_VIEW);
    assert_envelope(&fixture.requests()[2], UNIFIED_LOGIN_URL, LOGIN_VIEW);
}
