//! MC request-envelope, parsing, file-rule and guid-chain regressions.
//! All traffic stays on loopback; no captured payloads are embedded.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use apprewrite_core::mc::{
    MC_MAX_BYTES, McApplication, McDetail, McDraft, McDropdowns, McFile, McFilters, McOption, McTab,
};
use apprewrite_core::{ApiClient, Error};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

#[derive(Clone, Debug)]
struct Captured {
    path: String,
    body: Value,
}

struct Fixture {
    base: String,
    requests: Arc<Mutex<Vec<Captured>>>,
}

impl Fixture {
    fn new(responder: impl Fn(&str, &Value) -> (u16, String) + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let worker_requests = requests.clone();
        let responder = Arc::new(responder);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let responder = responder.clone();
                let requests = worker_requests.clone();
                thread::spawn(move || {
                    let mut raw = Vec::new();
                    let mut buffer = [0u8; 8192];
                    let mut body_at = None;
                    let mut content_length = 0usize;
                    loop {
                        let Ok(read) = stream.read(&mut buffer) else {
                            return;
                        };
                        if read == 0 {
                            break;
                        }
                        raw.extend_from_slice(&buffer[..read]);
                        if body_at.is_none()
                            && let Some(index) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                        {
                            body_at = Some(index + 4);
                            let headers = String::from_utf8_lossy(&raw[..index]);
                            content_length = headers
                                .lines()
                                .find_map(|line| {
                                    let (name, value) = line.split_once(':')?;
                                    name.eq_ignore_ascii_case("content-length")
                                        .then(|| value.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                        }
                        if let Some(start) = body_at
                            && raw.len() >= start + content_length
                        {
                            break;
                        }
                    }
                    let request = String::from_utf8_lossy(&raw);
                    let path = request
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_owned();
                    let body = body_at
                        .and_then(|start| raw.get(start..start + content_length))
                        .and_then(|body| serde_json::from_slice(body).ok())
                        .unwrap_or(Value::Null);
                    requests.lock().unwrap().push(Captured {
                        path: path.clone(),
                        body: body.clone(),
                    });
                    let (status, body) = responder(&path, &body);
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json; charset=UTF-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                });
            }
        });
        Self {
            base: format!("http://{address}/NPGo/"),
            requests,
        }
    }

    fn client(&self) -> ApiClient {
        ApiClient::with_timeout(&self.base, Duration::from_secs(2)).unwrap()
    }

    fn requests(&self) -> Vec<Captured> {
        self.requests.lock().unwrap().clone()
    }

    fn request(&self, path: &str) -> Captured {
        self.requests()
            .into_iter()
            .find(|request| request.path.ends_with(path))
            .unwrap_or_else(|| panic!("no request ending with {path}"))
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn data(body: Value) -> (u16, String) {
    (200, json!({ "data": body }).to_string())
}

/// The MC list and NPGo detail screens send the student aggregate; the NPAL
/// action resolves its student from it.
fn card_info() -> (u16, String) {
    data(json!({
        "StudentInfo": {
            "StudentId": "S123",
            "Name": "Test Student",
            "StudentNumber": "S123",
            "StudentCourse": "Course",
            "StudentSchool": "School"
        },
        "CurrentDateTime": "2026-12-03T00:00:00Z"
    }))
}

fn sample_application() -> McApplication {
    McApplication {
        id: "0".into(),
        absence_reason_code: "R1".into(),
        absence_reason_description: "Influenza".into(),
        absence_reason_is_mc: true,
        start_date: "2026-12-01".into(),
        end_date: "2026-12-02".into(),
        duration: 2,
        mc_number: "MC-123".into(),
        clinic_tel_number: "61234567".into(),
        date_of_issued: "2026-12-02".into(),
        clinic_name_remarks: "Test clinic".into(),
        absence_from_code: "A1".into(),
        absence_from_description: "First day".into(),
        ..Default::default()
    }
}

fn sample_pdf() -> Vec<u8> {
    b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\ntrailer\n<<>>\n%%EOF\n".to_vec()
}

fn request_meta(captured: &Captured) -> (&Value, &Value) {
    (&captured.body["versionInfo"], &captured.body["viewName"])
}

#[test]
fn list_parses_both_sources_and_uses_catalogue_envelopes() {
    let fixture = Fixture::new(|path, _| {
        if path.contains("moduleversioninfo") {
            (200, r#"{"versionToken":"test-module"}"#.to_owned())
        } else if path.ends_with("ActionGetCardInfo") {
            card_info()
        } else if path.ends_with("DataActionGet_FilterStatus_Dropdown") {
            data(json!({
                "NPAL_Values": {
                    "List": [
                        { "StatusDescription": "Approved" },
                        { "StatusDescription": "Pending" }
                    ]
                }
            }))
        } else if path.ends_with("DataActionGetNPGo_MCList") {
            // The deployed list serialises this output as a bare array.
            data(json!({
                "NPGo_MCLIst": [{
                    "LeaveApplication": {
                        "Id": 42,
                        "StudentId": "s",
                        "StudentName": "Student",
                        "AbsenceReasonIsMC": true,
                        "StartDate": "2026-12-01",
                        "EndDate": "2026-12-02",
                        "Duration": 2,
                        "MCNumber": "MC-1"
                    },
                    "LeaveApplicationStatus": {
                        "Id": 2,
                        "Label": "Pending",
                        "Order": 1,
                        "Is_Active": true,
                        "ShowInNPGo": true
                    }
                }]
            }))
        } else if path.ends_with("DataActionGetNPAL_MCList") {
            data(json!({
                "MCView_Response": {
                    "IsSuccess": true,
                    "ErrorMessage": "",
                    "MCViewData": {
                        "List": [{
                            "TransactionNumber": "T-1",
                            "Term": "2026/1",
                            "MCStartDate": "2026-11-01",
                            "MCEndDate": "2026-11-02",
                            "AbsentReasonCode": "R2",
                            "AbsentReasonDesc": "Migraine",
                            "ApprovalStatus": "Approved",
                            "ApprovedRejectReason": "",
                            "MCNumber": "MC-2",
                            "TelephoneNumber": "61234567",
                            "AbsentFromCode": "A2",
                            "AbsentFromDesc": "Second day",
                            "DateIssued": "2026-11-01",
                            "ClinicName": "Test clinic",
                            "SubmissionDate": "2026-11-03",
                            "SubmissionTime": "09:00:00",
                            "Filename": "record.pdf"
                        }]
                    }
                },
                "ErrorMsg": ""
            }))
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client();
    let rt = runtime();
    let client = rt.block_on(client.mc_client()).unwrap();
    let lists = rt
        .block_on(client.mc_list(McTab::Submission, &McFilters::default()))
        .unwrap();

    assert_eq!(lists.statuses, ["Approved", "Pending"]);
    assert_eq!(lists.npgo.len(), 1);
    assert_eq!(lists.npgo[0].leave_application.id, "42");
    assert_eq!(lists.npgo[0].leave_application_status.label, "Pending");
    assert!(lists.npgo[0].leave_application_status.is_active);
    assert_eq!(lists.npal.len(), 1);
    assert_eq!(lists.npal[0].transaction_number, "T-1");
    assert_eq!(lists.npal[0].absent_reason_desc, "Migraine");
    assert!(lists.npal_error.is_none());

    let npgo = fixture.request("DataActionGetNPGo_MCList");
    assert_eq!(
        npgo.path,
        "/NPGo/screenservices/NPGo/PCM2/MCListPage/DataActionGetNPGo_MCList"
    );
    let (version, view) = request_meta(&npgo);
    assert_eq!(version["apiVersion"], "1vCIugK3K8QuiTBAcaydKg");
    assert_eq!(view, "PCM2.MCListPage");
    assert_eq!(npgo.body["screenData"]["variables"]["ActiveTab"], "2");
    assert_eq!(
        npgo.body["screenData"]["variables"]["GetStudentInfo"]["List"]["List"][0]["StudentInfo"]["StudentId"],
        "S123"
    );
    assert_eq!(
        npgo.body["screenData"]["variables"]["MC_Filters"]["StartDate"],
        "1900-01-01"
    );
    assert!(npgo.body.get("inputParameters").is_none());

    let npal = fixture.request("DataActionGetNPAL_MCList");
    assert_eq!(
        npal.path,
        "/NPGo/screenservices/NPGo/PCM2/MCListPage/DataActionGetNPAL_MCList"
    );
    let (version, view) = request_meta(&npal);
    assert_eq!(version["apiVersion"], "AH+m_e2Rx569yrECe7mDnw");
    assert_eq!(view, "PCM2.MCListPage");
    assert_eq!(npal.body["screenData"]["variables"]["ActiveTab"], "1");
    assert_eq!(
        npal.body["screenData"]["variables"]["GetStudentInfo"]["List"]["List"][0]["StudentInfo"]["StudentId"],
        "S123"
    );
}

#[test]
fn npal_failure_message_is_preserved_without_a_response_record() {
    let fixture = Fixture::new(|path, _| {
        if path.contains("moduleversioninfo") {
            (200, r#"{"versionToken":"v"}"#.to_owned())
        } else if path.ends_with("ActionGetCardInfo") {
            card_info()
        } else if path.ends_with("DataActionGet_FilterStatus_Dropdown") {
            data(json!({ "NPAL_Values": { "List": [] } }))
        } else if path.ends_with("DataActionGetNPGo_MCList") {
            data(json!({ "NPGo_MCLIst": [] }))
        } else if path.ends_with("DataActionGetNPAL_MCList") {
            data(json!({ "ErrorMsg": "NPAL service unavailable" }))
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client();
    let rt = runtime();
    let client = rt.block_on(client.mc_client()).unwrap();
    let lists = rt
        .block_on(client.mc_list(McTab::Approval, &McFilters::default()))
        .unwrap();
    assert_eq!(
        lists.npal_error.as_deref(),
        Some("NPAL service unavailable")
    );
}

#[test]
fn npgo_failure_does_not_hide_npal_records() {
    let fixture = Fixture::new(|path, _| {
        if path.contains("moduleversioninfo") {
            (200, r#"{"versionToken":"v"}"#.to_owned())
        } else if path.ends_with("ActionGetCardInfo") {
            card_info()
        } else if path.ends_with("DataActionGet_FilterStatus_Dropdown") {
            data(json!({ "NPAL_Values": { "List": [] } }))
        } else if path.ends_with("DataActionGetNPGo_MCList") {
            (500, r#"{"error":"temporarily unavailable"}"#.to_owned())
        } else if path.ends_with("DataActionGetNPAL_MCList") {
            data(json!({
                "MCView_Response": {
                    "IsSuccess": true,
                    "ErrorMessage": "",
                    "MCViewData": { "List": [{
                        "TransactionNumber": "T-1",
                        "ApprovalStatus": "Approved"
                    }] }
                },
                "ErrorMsg": ""
            }))
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client();
    let rt = runtime();
    let client = rt.block_on(client.mc_client()).unwrap();
    let lists = rt
        .block_on(client.mc_list(McTab::Approval, &McFilters::default()))
        .unwrap();
    assert!(lists.npgo_error.is_some());
    assert_eq!(lists.npal.len(), 1);
    assert!(lists.npal_error.is_none());
}

#[test]
fn list_session_failure_propagates_instead_of_becoming_a_notice() {
    let fixture = Fixture::new(|path, _| {
        if path.contains("moduleversioninfo") {
            (200, r#"{"versionToken":"v"}"#.to_owned())
        } else if path.ends_with("ActionGetCardInfo") {
            card_info()
        } else if path.ends_with("DataActionGet_FilterStatus_Dropdown") {
            data(json!({ "NPAL_Values": { "List": [] } }))
        } else if path.ends_with("DataActionGetNPGo_MCList") {
            (200, r#"{"data":{}}"#.to_owned())
        } else if path.ends_with("DataActionGetNPAL_MCList") {
            (401, r#"{"error":"expired"}"#.to_owned())
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client();
    let rt = runtime();
    let client = rt.block_on(client.mc_client()).unwrap();
    let result = rt.block_on(client.mc_list(McTab::Approval, &McFilters::default()));
    assert!(matches!(result, Err(Error::NotLoggedIn)));
}

#[test]
fn npgo_detail_parses_status_record_and_attachment_metadata() {
    let fixture = Fixture::new(|path, body| {
        if path.contains("moduleversioninfo") {
            (200, r#"{"versionToken":"v"}"#.to_owned())
        } else if path.ends_with("ActionGetCardInfo") {
            card_info()
        } else if path.ends_with("DataActionGetNPGo_MCDetails") {
            assert_eq!(body["viewName"], "PCM2.MCViewPage");
            data(json!({
                "LeaveApplication": {
                    "LeaveApplication": {
                        "Id": "42",
                        "StudentId": "s",
                        "StudentName": "Student",
                        "AbsenceReasonDescription": "Influenza",
                        "StartDate": "2026-12-01",
                        "EndDate": "2026-12-02",
                        "Duration": 2,
                        "MCNumber": "MC-1",
                        "LeaveApplicationStatusId": 2
                    },
                    "LeaveApplicationStatus": {
                        "Id": 2,
                        "Label": "Pending",
                        "Order": 1,
                        "Is_Active": true,
                        "ShowInNPGo": true
                    }
                },
                "LeaveApplicationAttachments": {
                    "List": [{
                        "LeaveApplicationAttachment": {
                            "Id": "7",
                            "LeaveApplicationId": "42",
                            "FileType": "pdf",
                            "FileSize": "128",
                            "FileName": "record.pdf",
                            "BlobName": "blob"
                        }
                    }]
                }
            }))
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client();
    let rt = runtime();
    let client = rt.block_on(client.mc_client()).unwrap();
    let detail = rt.block_on(client.mc_npgo_detail("42")).unwrap();
    let McDetail::Npgo(row, attachments) = detail else {
        panic!("expected an NPGo detail");
    };
    assert_eq!(row.leave_application.id, "42");
    assert_eq!(row.leave_application_status.label, "Pending");
    assert!(row.leave_application_status.is_active);
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].file_name, "record.pdf");
    assert_eq!(attachments[0].file_size, "128");

    let request = fixture.request("DataActionGetNPGo_MCDetails");
    assert_eq!(
        request.path,
        "/NPGo/screenservices/NPGo/PCM2/MCViewPage/DataActionGetNPGo_MCDetails"
    );
    let (version, view) = request_meta(&request);
    assert_eq!(version["apiVersion"], "vsh04uSgotWikszJA0kdkw");
    assert_eq!(view, "PCM2.MCViewPage");
    assert_eq!(
        request.body["screenData"]["variables"]["NPGo_LeaveApplicationId"],
        "42"
    );
    assert_eq!(request.body["screenData"]["variables"]["ActiveTab"], "2");
    assert_eq!(
        request.body["screenData"]["variables"]["GetStudentInfo"]["List"]["List"][0]["StudentInfo"]
            ["StudentId"],
        "S123"
    );
}

#[test]
fn dropdowns_and_edit_feature_toggle_parse_their_catalogue_shapes() {
    let fixture = Fixture::new(|path, body| {
        if path.contains("moduleversioninfo") {
            (200, r#"{"versionToken":"v"}"#.to_owned())
        } else if path.ends_with("ActionGetCardInfo") {
            card_info()
        } else if path.ends_with("DataActionGetDropdownValues") {
            assert_eq!(body["viewName"], "PCM2.MCEditPage");
            data(json!({
                "AbsenceReason": {
                    "List": [{
                        "AbsenceReasonValues": {
                            "FieldValue": "R1",
                            "Description": "Influenza",
                            "MCIndicator": true
                        }
                    }]
                },
                "AbsenceFrom": {
                    "List": [{
                        "AbsenceFromValues": {
                            "FieldValue": "A1",
                            "Description": "First day",
                            "Notes": "Before class"
                        }
                    }]
                }
            }))
        } else if path.ends_with("DataActionGetFeatureToggle") {
            assert_eq!(body["viewName"], "PCM2.MCEditPage");
            data(json!({
                "FT2026JanIsOn": true,
                "FT_CR001_Part2": true,
                "guid": "feature-guid"
            }))
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client();
    let rt = runtime();
    let client = rt.block_on(client.mc_client()).unwrap();
    let dropdowns = rt.block_on(client.mc_dropdowns()).unwrap();
    assert_eq!(dropdowns.reasons.len(), 1);
    assert_eq!(dropdowns.reasons[0].field_value, "R1");
    assert!(dropdowns.reasons[0].mc_indicator);
    assert_eq!(dropdowns.absence_from[0].notes, "Before class");

    let toggle = rt.block_on(client.mc_edit_feature()).unwrap();
    assert!(toggle.partial_validation);
    assert!(toggle.january_2026);

    let dropdown = fixture.request("DataActionGetDropdownValues");
    let (version, view) = request_meta(&dropdown);
    assert_eq!(version["apiVersion"], "MCVrAEX3bi03qNnx11uhEw");
    assert_eq!(view, "PCM2.MCEditPage");
    assert_eq!(
        dropdown.body["screenData"]["variables"]["McLeaveApplicationId"],
        "0"
    );
    assert_eq!(
        dropdown.body["screenData"]["variables"]["GetStudentInfo"]["List"]["List"][0]["StudentInfo"]
            ["StudentId"],
        "S123"
    );

    let toggle = fixture.request("MCEditPage/DataActionGetFeatureToggle");
    let (version, view) = request_meta(&toggle);
    assert_eq!(version["apiVersion"], "2kxXHBLtXD9ufiMY8Txz1A");
    assert_eq!(view, "PCM2.MCEditPage");
    assert_eq!(
        toggle.body["screenData"]["variables"]["GetStudentInfo"]["List"]["List"][0]["StudentInfo"]
            ["StudentId"],
        "S123"
    );
}

#[test]
fn validation_create_and_submit_pin_the_guid_chain_and_base64() {
    let pdf = sample_pdf();
    let encoded = STANDARD.encode(&pdf);
    let expected_size = pdf.len();
    let fixture = Fixture::new(move |path, body| {
        if path.contains("moduleversioninfo") {
            (200, r#"{"versionToken":"test-module"}"#.to_owned())
        } else if path.ends_with("ActionGetCardInfo") {
            data(json!({
                "StudentInfo": {
                    "StudentId": "S123",
                    "Name": "Test Student",
                    "StudentNumber": "S123"
                },
                "CurrentDateTime": "2026-12-03T00:00:00Z"
            }))
        } else if path.ends_with("MCEditPage/DataActionGetFeatureToggle") {
            data(json!({
                "FT2026JanIsOn": true,
                "FT_CR001_Part2": true,
                "guid": "feature-guid"
            }))
        } else if path.ends_with("ActionValidateMCPartial") {
            assert_eq!(body["inputParameters"]["Usersession"], "feature-guid");
            assert_eq!(body["inputParameters"]["File"].as_str().unwrap(), encoded);
            data(json!({
                "IsSuccess": true,
                "ErrorMessage": "",
                "IsFileError": false,
                "guid": "blob-guid",
                "FileType": "pdf",
                "FileSize": expected_size
            }))
        } else if path.ends_with("ActionMC_ValidateAndCreate") {
            assert_eq!(body["inputParameters"]["guid"], "blob-guid");
            assert_eq!(body["inputParameters"]["File"].as_str().unwrap(), encoded);
            assert_eq!(body["inputParameters"]["FileSize"], expected_size);
            data(json!({
                "IsSuccess": true,
                "ErrorMessage": "",
                "IsFileError": false,
                "LeaveApplicationId": "0"
            }))
        } else if path.ends_with("MCSummaryPage/DataActionGetFeatureToggle") {
            assert_eq!(body["screenData"]["variables"]["McLeaveApplicationId"], "0");
            assert_eq!(body["screenData"]["variables"]["LeaveApplicationId"], "0");
            data(json!({ "FT_CR001_Part2": true }))
        } else if path.ends_with("ActionMC_ScanFileAndSubmit") {
            assert_eq!(body["inputParameters"]["LeaveApplicationId"], "0");
            assert_eq!(body["inputParameters"]["BlobName"], "blob-guid");
            assert_eq!(
                body["inputParameters"]["LeaveApplicationAttachment"]["BlobName"],
                "blob-guid"
            );
            data(json!({ "IsSuccess": true, "IsAllowed": true, "ErrMsg": "" }))
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client();
    let rt = runtime();
    let client = rt.block_on(client.mc_client()).unwrap();
    let feature = rt.block_on(client.mc_edit_feature()).unwrap();
    let file = McFile::new("record.pdf".into(), pdf).unwrap();
    let validated = rt
        .block_on(client.mc_validate(sample_application(), &file, false, &feature))
        .unwrap();
    let pending = rt.block_on(client.mc_create(validated)).unwrap();
    let summary = rt.block_on(client.mc_summary_feature(&pending)).unwrap();
    assert!(summary.partial_validation);
    let result = rt.block_on(client.mc_scan_and_submit(&pending)).unwrap();
    assert!(result.is_success && result.is_allowed);

    let validate = fixture.request("ActionValidateMCPartial");
    assert_eq!(
        validate.path,
        "/NPGo/screenservices/NPGo/ActionValidateMCPartial"
    );
    let (version, view) = request_meta(&validate);
    assert_eq!(version["apiVersion"], "OV_XJvomJNvHkIYhq5gC7A");
    assert_eq!(view, "PCM2.MCEditPage");
    assert_eq!(
        validate.body["inputParameters"]["LeaveApplication"]["StudentId"],
        "S123"
    );
    assert_eq!(
        validate.body["inputParameters"]["LeaveApplication"]["StudentName"],
        "Test Student"
    );
    assert_eq!(validate.body["inputParameters"]["IsSingapore"], false);
    assert!(validate.body.get("screenData").is_none());

    let create = fixture.request("ActionMC_ValidateAndCreate");
    assert_eq!(
        create.path,
        "/NPGo/screenservices/NPGo/PCM2/MCEditPage/ActionMC_ValidateAndCreate"
    );
    let (version, view) = request_meta(&create);
    assert_eq!(version["apiVersion"], "Mj+VSbaDilW6q5Bmhh_RWQ");
    assert_eq!(view, "PCM2.MCEditPage");
    assert_eq!(
        create.body["inputParameters"]["LeaveApplicationAttachment"]["FileName"],
        "record.pdf"
    );
    assert_eq!(
        create.body["inputParameters"]["LeaveApplicationAttachment"]["BlobName"],
        ""
    );
    assert_eq!(create.body["inputParameters"]["FileType"], "pdf");
    assert_eq!(
        create.body["inputParameters"]["LeaveApplication"]["Id"],
        "0"
    );
    let summary = fixture.request("MCSummaryPage/DataActionGetFeatureToggle");
    let (version, view) = request_meta(&summary);
    assert_eq!(version["apiVersion"], "UuE9pdEEmEUWvCNc5JKWWg");
    assert_eq!(view, "PCM2.MCSummaryPage");
    assert_eq!(
        summary.body["screenData"]["variables"]["LeaveApplication2"]["LeaveApplicationStatusId"],
        3
    );
    assert_eq!(
        summary.body["screenData"]["variables"]["GetStudentInfo"]["List"]["List"][0]["StudentInfo"]
            ["StudentId"],
        "S123"
    );

    let scan = fixture.request("ActionMC_ScanFileAndSubmit");
    assert_eq!(
        scan.path,
        "/NPGo/screenservices/NPGo/PCM2/MCSummaryPage/ActionMC_ScanFileAndSubmit"
    );
    let (version, view) = request_meta(&scan);
    assert_eq!(version["apiVersion"], "_x_zpxsQfjESyqFvZSxlxg");
    assert_eq!(view, "PCM2.MCSummaryPage");
    assert_eq!(
        scan.body["inputParameters"]["LeaveApplication"]["LeaveApplicationStatusId"],
        3
    );
    assert_eq!(
        scan.body["inputParameters"]["LeaveApplicationAttachment"]["FileSize"],
        expected_size.to_string()
    );
}

#[test]
fn rejected_validation_preserves_the_file_error_and_message() {
    let pdf = sample_pdf();
    let fixture = Fixture::new(move |path, _| {
        if path.contains("moduleversioninfo") {
            (200, r#"{"versionToken":"v"}"#.to_owned())
        } else if path.ends_with("ActionGetCardInfo") {
            data(json!({
                "StudentInfo": { "StudentId": "S123", "Name": "Test Student" },
                "CurrentDateTime": "2026-12-03T00:00:00Z"
            }))
        } else if path.ends_with("MCEditPage/DataActionGetFeatureToggle") {
            data(json!({ "FT_CR001_Part2": true, "guid": "feature-guid" }))
        } else if path.ends_with("ActionValidateMCPartial") {
            data(json!({
                "IsSuccess": false,
                "ErrorMessage": "Invalid file type.",
                "IsFileError": true,
                "guid": "",
                "FileType": "",
                "FileSize": 0
            }))
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client();
    let rt = runtime();
    let client = rt.block_on(client.mc_client()).unwrap();
    let feature = rt.block_on(client.mc_edit_feature()).unwrap();
    let file = McFile::new("record.pdf".into(), pdf).unwrap();
    let result = rt.block_on(client.mc_validate(sample_application(), &file, true, &feature));
    let Err(error) = result else {
        panic!("expected a validation rejection");
    };
    assert!(
        matches!(
            error,
            Error::McRejected {
                ref message,
                is_file_error: true
            } if message == "Invalid file type."
        ),
        "unexpected error: {error:?}"
    );
}

#[test]
fn validation_rejects_mismatched_file_metadata() {
    let pdf = sample_pdf();
    let fixture = Fixture::new(move |path, _| {
        if path.contains("moduleversioninfo") {
            (200, r#"{"versionToken":"v"}"#.to_owned())
        } else if path.ends_with("ActionGetCardInfo") {
            data(json!({
                "StudentInfo": { "StudentId": "S123", "Name": "Test Student" },
                "CurrentDateTime": "2026-12-03T00:00:00Z"
            }))
        } else if path.ends_with("MCEditPage/DataActionGetFeatureToggle") {
            data(json!({ "FT_CR001_Part2": true, "guid": "feature-guid" }))
        } else if path.ends_with("ActionValidateMCPartial") {
            data(json!({
                "IsSuccess": true,
                "ErrorMessage": "",
                "IsFileError": false,
                "guid": "blob-guid",
                "FileType": "pdf",
                "FileSize": 1
            }))
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client();
    let rt = runtime();
    let client = rt.block_on(client.mc_client()).unwrap();
    let feature = rt.block_on(client.mc_edit_feature()).unwrap();
    let file = McFile::new("record.pdf".into(), pdf).unwrap();
    let result = rt.block_on(client.mc_validate(sample_application(), &file, true, &feature));
    assert!(matches!(result, Err(Error::Unverified(_))));
}

#[test]
fn scan_reports_an_allowed_but_unsuccessful_result() {
    let pdf = sample_pdf();
    let expected_size = pdf.len();
    let fixture = Fixture::new(move |path, _| {
        if path.contains("moduleversioninfo") {
            (200, r#"{"versionToken":"v"}"#.to_owned())
        } else if path.ends_with("ActionGetCardInfo") {
            data(json!({
                "StudentInfo": { "StudentId": "S123", "Name": "Test Student" },
                "CurrentDateTime": "2026-12-03T00:00:00Z"
            }))
        } else if path.ends_with("MCEditPage/DataActionGetFeatureToggle") {
            data(json!({ "FT_CR001_Part2": true, "guid": "feature-guid" }))
        } else if path.ends_with("ActionValidateMCPartial") {
            data(json!({
                "IsSuccess": true,
                "IsFileError": false,
                "guid": "blob-guid",
                "FileType": "pdf",
                "FileSize": expected_size
            }))
        } else if path.ends_with("ActionMC_ValidateAndCreate") {
            data(json!({
                "IsSuccess": true,
                "IsFileError": false,
                "LeaveApplicationId": "0"
            }))
        } else if path.ends_with("MCSummaryPage/DataActionGetFeatureToggle") {
            data(json!({ "FT_CR001_Part2": true }))
        } else if path.ends_with("ActionMC_ScanFileAndSubmit") {
            data(json!({
                "IsSuccess": false,
                "IsAllowed": true,
                "ErrMsg": "The attachment could not be scanned."
            }))
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client();
    let rt = runtime();
    let client = rt.block_on(client.mc_client()).unwrap();
    let feature = rt.block_on(client.mc_edit_feature()).unwrap();
    let file = McFile::new("record.pdf".into(), pdf).unwrap();
    let validated = rt
        .block_on(client.mc_validate(sample_application(), &file, true, &feature))
        .unwrap();
    let pending = rt.block_on(client.mc_create(validated)).unwrap();
    let result = rt.block_on(client.mc_scan_and_submit(&pending)).unwrap();
    assert!(!result.is_success);
    assert!(result.is_allowed);
    assert_eq!(result.err_msg, "The attachment could not be scanned.");
}

#[test]
fn file_rules_accept_only_one_bounded_jpeg_or_pdf() {
    let jpeg = vec![0xff, 0xd8, 0xff, 0x00];
    assert!(McFile::new("photo.JPG".into(), jpeg.clone()).is_ok());
    assert!(McFile::new("photo.jpeg".into(), jpeg).is_ok());
    assert!(McFile::new("record.PDF".into(), sample_pdf()).is_ok());

    assert!(McFile::new("record.txt".into(), b"hello".to_vec()).is_err());
    assert!(McFile::new("record.pdf".into(), vec![0xff, 0xd8, 0xff]).is_err());
    assert!(McFile::new("record.jpg".into(), b"%PDF-1.4".to_vec()).is_err());
    assert!(McFile::new("empty.pdf".into(), Vec::new()).is_err());
    assert!(McFile::new("big.pdf".into(), vec![0; MC_MAX_BYTES + 1]).is_err());
}

#[test]
fn draft_prepare_derives_duration_and_requires_mc_fields() {
    let options = McDropdowns {
        reasons: vec![
            McOption {
                field_value: "R1".into(),
                description: "Influenza".into(),
                mc_indicator: true,
                notes: String::new(),
            },
            McOption {
                field_value: "R2".into(),
                description: "Leave".into(),
                mc_indicator: false,
                notes: String::new(),
            },
        ],
        absence_from: vec![McOption {
            field_value: "A1".into(),
            description: "First day".into(),
            mc_indicator: false,
            notes: "Note".into(),
        }],
    };
    let mut draft = McDraft {
        reason: "R1".into(),
        absence_from: "A1".into(),
        start: "2026-12-01".into(),
        end: "2026-12-03".into(),
        issued: "2026-12-03".into(),
        number: "MC-1".into(),
        phone: "61234567".into(),
        clinic_remarks: "Clinic".into(),
        declared: true,
        ..Default::default()
    };
    let application = draft.prepare(&options).unwrap();
    assert_eq!(application.duration, 3);
    assert_eq!(application.start_date, "2026-12-01");
    assert_eq!(application.absence_reason_code, "R1");
    assert_eq!(application.absence_from_code, "A1");
    assert!(application.absence_reason_is_mc);

    draft.end = "2026-11-30".into();
    assert!(draft.prepare(&options).is_err());
    draft.end = "2026-12-03".into();
    draft.declared = false;
    assert!(draft.prepare(&options).is_err());
}

#[test]
fn npal_detail_fills_a_missing_reason_from_the_widget_dictionary() {
    let fixture = Fixture::new(|path, body| {
        if path.contains("moduleversioninfo") {
            (200, r#"{"versionToken":"v"}"#.to_owned())
        } else if path.ends_with("ActionGetCardInfo") {
            data(json!({
                "StudentInfo": { "StudentId": "S123", "Name": "Test Student" },
                "CurrentDateTime": "2026-12-03T00:00:00Z"
            }))
        } else if path.ends_with("DataActionGetAbsenceReason") {
            assert_eq!(body["viewName"], "PCM2.MCViewPage");
            assert_eq!(
                body["screenData"]["variables"]["MCView_Response"]["AbsentReasonCode"],
                "R2"
            );
            data(json!({
                "AbsenceReasonList": {
                    "List": [{
                        "FieldValue": "R2",
                        "Description": "Migraine",
                        "MCIndicator": true
                    }]
                }
            }))
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client();
    let rt = runtime();
    let client = rt.block_on(client.mc_client()).unwrap();
    let row = apprewrite_core::mc::McNpalRow {
        absent_reason_code: "R2".into(),
        ..Default::default()
    };
    let detail = rt.block_on(client.mc_npal_detail(row)).unwrap();
    let McDetail::Npal(row) = detail else {
        panic!("expected an NPAL detail");
    };
    assert_eq!(row.absent_reason_desc, "Migraine");

    let request = fixture.request("DataActionGetAbsenceReason");
    let (version, view) = request_meta(&request);
    assert_eq!(version["apiVersion"], "xk3X+nVyU7OZqp5oJItYXQ");
    assert_eq!(view, "PCM2.MCViewPage");
    assert_eq!(request.body["screenData"]["variables"]["StudentId"], "S123");
}

#[test]
fn npal_download_posts_the_widget_request_and_decodes_the_attachment() {
    let pdf = sample_pdf();
    let encoded = STANDARD.encode(&pdf);
    let fixture = Fixture::new(move |path, body| {
        if path.contains("moduleversioninfo") {
            (200, r#"{"versionToken":"v"}"#.to_owned())
        } else if path.ends_with("ActionGetCardInfo") {
            data(json!({
                "StudentInfo": { "StudentId": "S123", "Name": "Test Student" },
                "CurrentDateTime": "2026-12-03T00:00:00Z"
            }))
        } else if path.ends_with("ActionMC_DownloadAttachment") {
            assert_eq!(body["inputParameters"]["Request"]["StudentId"], "S123");
            assert_eq!(
                body["inputParameters"]["Request"]["TransactionNumber"],
                "T-1"
            );
            assert_eq!(body["inputParameters"]["Request"]["Filename"], "record.pdf");
            data(json!({
                "BinaryData": encoded,
                "Error": { "hasError": false, "ErrorMessage": "" }
            }))
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client();
    let rt = runtime();
    let client = rt.block_on(client.mc_client()).unwrap();
    let row = apprewrite_core::mc::McNpalRow {
        transaction_number: "T-1".into(),
        filename: "record.pdf".into(),
        ..Default::default()
    };
    let download = rt.block_on(client.mc_download_npal(&row)).unwrap();
    assert_eq!(download.bytes, pdf);
    assert_eq!(download.name, "record.pdf");
    assert_eq!(download.mime, "application/pdf");

    let request = fixture.request("ActionMC_DownloadAttachment");
    assert_eq!(
        request.path,
        "/NPGo/screenservices/NPGo/Widgets/MCView_NPAL/ActionMC_DownloadAttachment"
    );
    let (version, view) = request_meta(&request);
    assert_eq!(version["apiVersion"], "UvRR6yplqS9kCqem9fHE_Q");
    assert_eq!(view, "Widgets.MCView_NPAL");
}

#[test]
fn npgo_download_uses_the_leave_application_id_and_sanitises_the_name() {
    let pdf = sample_pdf();
    let encoded = STANDARD.encode(&pdf);
    let fixture = Fixture::new(move |path, body| {
        if path.contains("moduleversioninfo") {
            (200, r#"{"versionToken":"v"}"#.to_owned())
        } else if path.ends_with("ActionDownload_Local_MCAttachment") {
            assert_eq!(body["inputParameters"]["LeaveApplicationId"], "42");
            data(json!({
                "BinaryData": encoded,
                "Error": { "hasError": false, "ErrorMessage": "" }
            }))
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client();
    let rt = runtime();
    let client = rt.block_on(client.mc_client()).unwrap();
    let download = rt
        .block_on(client.mc_download_npgo("42", "../../evil.PDF", "pdf"))
        .unwrap();
    assert_eq!(download.bytes, pdf);
    assert_eq!(download.name, "evil.PDF");
    assert_eq!(download.mime, "application/pdf");

    let request = fixture.request("ActionDownload_Local_MCAttachment");
    assert_eq!(
        request.path,
        "/NPGo/screenservices/NPGo/Widgets/MCView_NPGo/ActionDownload_Local_MCAttachment"
    );
    let (version, view) = request_meta(&request);
    assert_eq!(version["apiVersion"], "bfwnUyT3hggtTDnVyLrSTw");
    assert_eq!(view, "Widgets.MCView_NPGo");
}

#[test]
fn download_error_record_keeps_the_server_reason() {
    let fixture = Fixture::new(|path, _| {
        if path.contains("moduleversioninfo") {
            (200, r#"{"versionToken":"v"}"#.to_owned())
        } else if path.ends_with("ActionDownload_Local_MCAttachment") {
            data(json!({
                "BinaryData": "",
                "Error": { "hasError": true, "ErrorMessage": "Attachment unavailable." }
            }))
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client();
    let rt = runtime();
    let client = rt.block_on(client.mc_client()).unwrap();
    let error = rt
        .block_on(client.mc_download_npgo("42", "record.pdf", "pdf"))
        .unwrap_err();
    assert!(
        matches!(error, Error::Other(ref message) if message == "Attachment unavailable."),
        "unexpected error: {error:?}"
    );
}
