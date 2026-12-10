//! Wire-level contract tests: bounded timeouts, JSON 503 handling, suspended
//! polling and empty-vs-failed schedule reads. All traffic stays on loopback.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use apprewrite_core::api::GET_USER_SCHEDULE;
use apprewrite_core::protocol::{SuspendedRequest, SuspendedStatus};
use apprewrite_core::{ApiClient, Error};

struct Fixture {
    base: String,
    calls: Arc<AtomicUsize>,
}

impl Fixture {
    fn new(responder: impl Fn(&str, usize) -> (u16, String) + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let worker_calls = calls.clone();
        let responder = Arc::new(responder);
        let accept_responder = responder.clone();
        thread::spawn(move || {
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // Windows: accepted sockets inherit the listener's
                        // non-blocking flag, so bytes not yet arrived surface as
                        // WouldBlock and would drop the connection. Force blocking
                        // reads; each connection already has its own thread.
                        if stream.set_nonblocking(false).is_err() {
                            continue;
                        }
                        // Each connection gets its own thread: a stalled first response must not delay later requests.
                        let calls = worker_calls.clone();
                        let responder = accept_responder.clone();
                        thread::spawn(move || {
                            let mut buffer = [0u8; 4096];
                            let _ = stream.read(&mut buffer);
                            let request = String::from_utf8_lossy(&buffer);
                            let path = request
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("/")
                                .to_owned();
                            let count = calls.fetch_add(1, Ordering::SeqCst) + 1;
                            let (status, body) = responder(&path, count);
                            let response = format!(
                                "HTTP/1.1 {status}\r\nContent-Type: application/json; charset=UTF-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(response.as_bytes());
                            let _ = stream.flush();
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base: format!("http://{address}/NPGo/"),
            calls,
        }
    }

    fn client(&self, timeout: Duration) -> ApiClient {
        ApiClient::with_timeout(&self.base, timeout).unwrap()
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn delayed_response_yields_typed_timeout_within_bound_and_client_stays_usable() {
    let fixture = Fixture::new(|_, count| {
        if count == 1 {
            thread::sleep(Duration::from_millis(600));
        }
        (200, r#"{"data":{"List":[]}}"#.to_owned())
    });
    let client = fixture.client(Duration::from_millis(120));
    let rt = runtime();
    let start = Instant::now();
    let first = rt.block_on(client.user_schedule());
    let elapsed = start.elapsed();
    assert!(
        matches!(
            first,
            Err(Error::RequestTimeout { ref action, millis })
                if action == GET_USER_SCHEDULE && millis == 120
        ),
        "unexpected first result: {first:?}"
    );
    assert!(elapsed < Duration::from_secs(2), "took {elapsed:?}");

    // Same client, next call: the timed-out call must not poison the client or the worker.
    let second = rt.block_on(client.user_schedule()).unwrap();
    assert!(second.is_empty());
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 2);
}

#[test]
fn json_503_data_is_a_result_and_exception_is_an_error() {
    let fixture = Fixture::new(|path, _| {
        if path.contains("UnreadNotificationForReminder") {
            (
                503,
                r#"{"exception":{"message":"server busy","code":"BUSY"}}"#.to_owned(),
            )
        } else {
            (503, r#"{"data":{"List":[]}}"#.to_owned())
        }
    });
    let client = fixture.client(Duration::from_secs(2));
    let rt = runtime();
    let schedule = rt.block_on(client.user_schedule()).unwrap();
    assert!(schedule.is_empty(), "503 data must not be thrown away");
    let reminder = rt.block_on(client.home_unread_reminder());
    assert!(
        matches!(reminder, Err(Error::Server { ref message, .. }) if message == "server busy"),
        "unexpected reminder result: {reminder:?}"
    );
}

#[test]
fn suspended_poll_is_bounded_and_fails_closed_on_unknown_shapes() {
    let fixture = Fixture::new(|path, _| {
        if path.contains("weird") {
            (200, r#"{"unexpected":true}"#.to_owned())
        } else if path.contains("pending") {
            (200, r#"{"IsSuspended":true}"#.to_owned())
        } else {
            (200, r#"{"IsSuspended":false}"#.to_owned())
        }
    });
    let client = fixture.client(Duration::from_secs(2));
    let rt = runtime();
    let base = &fixture.base;

    let unknown = SuspendedRequest {
        request_token: "weird".to_owned(),
    };
    assert!(matches!(
        rt.block_on(client.poll_suspended(&unknown)),
        Err(Error::Unverified(_))
    ));

    let pending = SuspendedRequest {
        request_token: "pending".to_owned(),
    };
    let exhausted =
        rt.block_on(client.poll_suspended_bounded(&pending, 2, Duration::from_millis(1)));
    assert!(
        matches!(
            exhausted,
            Err(Error::SuspendedPollExhausted { ref token, attempts: 2 })
                if token == "pending"
        ),
        "unexpected poll result: {exhausted:?}"
    );

    let completed = SuspendedRequest {
        request_token: "done".to_owned(),
    };
    assert!(
        rt.block_on(client.poll_suspended(&completed))
            .is_ok_and(|status| matches!(status, SuspendedStatus::Completed(_))),
        "a known completion flag must resolve"
    );

    // Keep the constant referenced: this test must never silently talk to the real service.
    assert_ne!(base, apprewrite_core::PRODUCTION_BASE);
}

#[test]
fn captured_module_term_and_attendance_shapes_parse_over_the_wire() {
    use apprewrite_core::api::{MODULE_ATTENDANCE_LIST, TERM_PERIOD};

    let fixture = Fixture::new(|path, _| {
        if path.ends_with("ActionSyncModuleList_PL") {
            (
                200,
                r#"{"data":{"Modules":{"List":[{"ModulePrimaryKey":"m1","Description":"CYBER OPS","HasIPL":true,"HasOAL":true,"IsExaminable":false,"IsPLP":false,"AttendanceRate":"0.9333333333333333333333333333","IsExclAttendance":false,"GradeCapAttendanceRate":""}]},"DateTime":"2026-11-24T16:29:18Z"}}"#
                    .to_owned(),
            )
        } else if path.ends_with("ActionGetCurrentTermPeriod_PL") {
            (
                200,
                r#"{"data":{"TermBeginDate":"2026-10-18T16:00:00Z","TermEndDate":"2027-03-11T16:00:00Z","FreezeDate":"2027-01-29","GradeCapDate":"2027-02-02"}}"#
                    .to_owned(),
            )
        } else if path.contains("DataActionGetAttendanceList") {
            (
                200,
                r#"{"data":{"List":{"List":[{"PrimaryKey":"c1","ClassDescription":"CYBER OPS","StartDateTime":"2026-11-13T02:00:00Z","EndDateTime":"2026-11-13T04:00:00Z","MarkedOn":"2026-11-13T01:42:32Z","StatusAttendanceId":4,"StatusAttendanceLabel":"Present","HasStatusUpdate":false,"HasValidReason":false,"IsAttendGenerate":true,"UpdatedOn":"2026-11-24T16:01:05Z"}]},"Percentage":"0.9333333333333333333333333333","CalculatedOn":"2026-11-24T16:01:05Z","Period":"Semester: 19 Oct 2026 - 12 Mar 2027","FT2026Jan":true}}"#
                    .to_owned(),
            )
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client(Duration::from_secs(2));
    let rt = runtime();

    let modules = rt.block_on(client.module_list()).unwrap();
    assert_eq!(modules.len(), 1);
    assert!((modules[0].attendance_rate - 0.9333333333333333).abs() < 1e-12);

    let term = rt.block_on(client.term_period()).unwrap();
    assert_eq!(term.freeze_date, "2027-01-29");

    let attendance = rt.block_on(client.module_attendance("m1", 0)).unwrap();
    assert_eq!(attendance.list.list.len(), 1);
    assert_eq!(attendance.list.list[0].status_attendance_label, "Present");
    assert_eq!(attendance.list.list[0].status_attendance_id, 4);

    // The fixture only answers the three exact catalogue paths above.
    assert!(MODULE_ATTENDANCE_LIST.ends_with("DataActionGetAttendanceList"));
    assert!(TERM_PERIOD.ends_with("ActionGetCurrentTermPeriod_PL"));
}

#[test]
fn class_details_response_includes_module_id_and_staff_over_the_wire() {
    use apprewrite_core::api::CLASS_DETAILS;

    let fixture = Fixture::new(|path, _| {
        assert!(path.ends_with("DataActionGetClassDetails2"), "{path}");
        (
            200,
            r#"{"data":{"ClassDetails":{"Description":"CYBER OPS & THREAT INTEL","ModuleId":"0138451_COTICSF","StartDateTime":"2026-11-13T02:00:00Z","EndDateTime":"2026-11-13T04:00:00Z","Location":"BLK 37 # 04-02","UpdatedOn":"2026-11-13T03:59:00Z","StudentAttendanceId":"sa-1","AttendanceStatusId":3,"AttendanceStatusLabel":"Late","StudentRemark":"Bus delay","HasApprovedLeave":false,"StaffInfo":[{"StaffName":"Ms Ada Lee","StaffEmail":"ada.lee@np.edu.sg"}]}}}"#
                .to_owned(),
        )
    });
    let client = fixture.client(Duration::from_secs(2));
    let rt = runtime();

    let details = rt.block_on(client.class_details("class-1")).unwrap();
    assert_eq!(details.module_id, "0138451_COTICSF");
    assert_eq!(details.student_attendance_id, "sa-1");
    assert_eq!(details.attendance_status_label, "Late");
    assert_eq!(details.staff_info.len(), 1);
    assert_eq!(details.staff_info[0].staff_name, "Ms Ada Lee");
    assert!(CLASS_DETAILS.ends_with("DataActionGetClassDetails2"));
}

#[test]
fn class_staff_response_parses_the_staff_detail_widget() {
    use apprewrite_core::api::CLASS_STAFF;

    let fixture = Fixture::new(|path, _| {
        assert!(path.ends_with("DataActionGetClassStaffs"), "{path}");
        (
            200,
            r#"{"data":{"StaffInfoList":{"List":[{"StaffName":"Ms Ada Lee","StaffEmail":"ada.lee@np.edu.sg"},{"StaffName":"Mr Bo Tan","StaffEmail":"bo.tan@np.edu.sg"}]}}}"#
                .to_owned(),
        )
    });
    let client = fixture.client(Duration::from_secs(2));
    let rt = runtime();

    let staff = rt
        .block_on(client.class_staff("class-1", "module-1"))
        .unwrap();
    assert_eq!(staff.len(), 2);
    assert_eq!(staff[0].staff_name, "Ms Ada Lee");
    assert_eq!(staff[1].staff_email, "bo.tan@np.edu.sg");
    assert!(CLASS_STAFF.ends_with("DataActionGetClassStaffs"));
}

#[test]
fn captured_student_tests_and_oal_shapes_parse_over_the_wire() {
    use apprewrite_core::api::{GET_OAL_CLASSES, SYNC_STUDENT_TESTS};
    use apprewrite_core::model::ClassType;

    let fixture = Fixture::new(|path, _| {
        if path.ends_with("Timetable") {
            (200, "<!doctype html><title>Timetable</title>".to_owned())
        } else if path.ends_with("ActionSyncStudentTests") {
            (
                200,
                r#"{"data":{"IsExamReleased":true,"IsCTReleased":false,"ExamList":[{"PrimaryKey":"exam-1","Subject":"DATA STRUCTURES","Location":"BLK 37 # 04-02","StartTime":"2026-12-01T01:00:00Z","EndTime":"2026-12-01T03:00:00Z","ClassTypeId":4,"ClassTypeLabel":"Exam","SeatNo":"S12"}],"CTList":{"List":[{"PrimaryKey":"ct-1","Subject":"CYBER OPS","Location":"BLK 1 # 02-01","StartTime":"2026-11-30T02:00:00Z","EndTime":"2026-11-30T03:00:00Z","ClassTypeId":3,"ClassTypeLabel":"CT","SeatNo":"C07"}]}}}"#
                    .to_owned(),
            )
        } else if path.ends_with("ActionGetOALClasses") {
            (
                200,
                r#"{"data":{"List":[{"PrimaryKey":"oal-1","Subject":"OAL PROJECT","Location":"ONLINE","StartTime":"2026-12-03T06:00:00Z","EndTime":"2026-12-03T08:00:00Z","ClassTypeId":2,"ClassTypeLabel":"OAL","SeatNo":""}],"CurrentDateTime":"2026-11-26T00:00:00Z"}}"#
                    .to_owned(),
            )
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client(Duration::from_secs(2));
    let rt = runtime();

    let tests = rt.block_on(client.student_tests()).unwrap();
    assert!(tests.is_exam_released);
    assert!(!tests.is_ct_released);
    assert_eq!(tests.exam_list.len(), 1);
    assert_eq!(tests.exam_list[0].primary_key, "exam-1");
    assert_eq!(tests.exam_list[0].seat_no, "S12");
    assert_eq!(tests.exam_list[0].class_type(), ClassType::Exam);
    assert_eq!(tests.ct_list.len(), 1);
    assert_eq!(tests.ct_list[0].subject, "CYBER OPS");
    assert_eq!(tests.ct_list[0].class_type(), ClassType::CommonTest);

    let oal = rt.block_on(client.oal_classes()).unwrap();
    assert_eq!(oal.len(), 1);
    assert_eq!(oal[0].primary_key, "oal-1");
    assert_eq!(oal[0].class_type(), ClassType::Oal);

    assert!(SYNC_STUDENT_TESTS.ends_with("ActionSyncStudentTests"));
    assert!(GET_OAL_CLASSES.ends_with("ActionGetOALClasses"));
}

#[test]
fn student_tests_primes_the_timetable_screen_before_the_action() {
    let fixture = Fixture::new(|path, count| {
        if count == 1 {
            assert_eq!(path, "/NPGo/Timetable");
            (200, "<!doctype html><title>Timetable</title>".to_owned())
        } else if count == 2 {
            assert!(path.ends_with("ActionSyncStudentTests"), "{path}");
            (
                200,
                r#"{"data":{"IsExamReleased":false,"IsCTReleased":true,"ExamList":{"List":[],"EmptyListItem":{}},"CTList":{"List":[{"PrimaryKey":"ct-1","Subject":"CT","StartTime":"2026-12-14T08:30:00","EndTime":"2026-12-14T10:00:00","ClassTypeId":3,"ClassTypeLabel":"CT","SeatNo":"1"}]}}}"#
                    .to_owned(),
            )
        } else {
            panic!("unexpected request {count} {path}")
        }
    });
    let client = fixture.client(Duration::from_secs(2));
    let rt = runtime();

    let tests = rt.block_on(client.student_tests()).unwrap();
    assert!(tests.is_ct_released);
    assert!(!tests.is_exam_released);
    assert_eq!(tests.ct_list.len(), 1);
}

#[test]
fn notification_list_nested_rows_and_block_check_parse_over_the_wire() {
    let fixture = Fixture::new(|path, _| {
        if path.ends_with("ActionCheck_StudentBlockNotification") {
            (200, r#"{"data":{"HasBlockNotification":true}}"#.to_owned())
        } else if path.ends_with("DataActionGetNotificationList") {
            (
                200,
                r#"{"data":{"Notification":{"List":[{"NotificationStudent":{"Id":"1","NotificationId":"7","StudentId":"s1","HasAcknowlegdedNotification":true,"AcknowledgeOn":"2026-11-20T01:00:00Z","NotificationIsOpened":true,"CreatedBy":"","CreatedOn":"1900-01-01T00:00:00","UpdatedBy":"","UpdatedOn":"1900-01-01T00:00:00"},"Notification":{"Id":"7","NotificationTypeId":2,"LinkedId":"0","Title":"Lab poll","Body":"Choose a slot","IsMandatory":true,"StartDateTime":"2026-11-20T00:00:00Z","EndDateTime":"2026-11-27T00:00:00Z","NotificationStatusId":1,"IsReportGenerated":false,"GenerateErrorOn":"1900-01-01T00:00:00","IsBlockNPGo":false,"CreatedBy_UserId":9,"CreatedBy":"","CreatedOn":"1900-01-01T00:00:00","UpdatedBy":"","UpdatedOn":"1900-01-01T00:00:00"}}]}}}"#
                    .to_owned(),
            )
        } else {
            panic!("unexpected path {path}")
        }
    });
    let client = fixture.client(Duration::from_secs(2));
    let rt = runtime();

    let rows = rt.block_on(client.notifications(20)).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].notification.id, 7);
    assert_eq!(rows[0].notification.title, "Lab poll");
    assert_eq!(
        rows[0].notification.kind(),
        apprewrite_core::model::NotificationKind::QuickPoll
    );
    assert!(rows[0].notification_student.notification_is_opened);
    assert!(rows[0].notification_student.has_acknowlegded_notification);

    assert!(rt.block_on(client.is_student_blocked()).unwrap());
}
