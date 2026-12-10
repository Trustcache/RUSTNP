//! Domain DTOs observed in the shipped OutSystems model files.
//!
//! Field names match the server JSON (`PascalCase` unless an explicit `rename`
//! preserves an acronym such as `HasIPL`). Everything is `#[serde(default)]`
//! and ignores unknown fields: the server response shapes were reconstructed
//! statically and must not be rejected because of an unseen extra attribute.
//! Dates stay strings because their exact wire format is not live-verified.
//! Nothing is redacted in these types; redaction belongs in logging/UI.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const CLASS_TYPE_IPL: i64 = 1;
pub const CLASS_TYPE_OAL: i64 = 2;
pub const CLASS_TYPE_CT: i64 = 3;
pub const CLASS_TYPE_EXAM: i64 = 4;

pub const NOTIFICATION_TYPE_NOTIFICATION: i64 = 1;
pub const NOTIFICATION_TYPE_QUICK_POLL: i64 = 2;
pub const NOTIFICATION_TYPE_CLASS: i64 = 3;
pub const NOTIFICATION_TYPE_SYSTEM: i64 = 4;

pub const QUESTION_TYPE_MULTIPLE_CHOICES: i64 = 1;
pub const QUESTION_TYPE_DROPDOWN: i64 = 2;
pub const QUESTION_TYPE_CHECKBOX: i64 = 3;
pub const QUESTION_TYPE_FREE_TEXT: i64 = 4;

pub const ATTENDANCE_UNMARKED: i64 = 1;
pub const ATTENDANCE_ABSENT: i64 = 2;
pub const ATTENDANCE_ABSENT_LATE: i64 = 3;
pub const ATTENDANCE_PRESENT: i64 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassType {
    Ipl,
    Oal,
    CommonTest,
    Exam,
    Unknown(i64),
}

impl ClassType {
    pub fn from_id(id: i64) -> Self {
        match id {
            CLASS_TYPE_IPL => Self::Ipl,
            CLASS_TYPE_OAL => Self::Oal,
            CLASS_TYPE_CT => Self::CommonTest,
            CLASS_TYPE_EXAM => Self::Exam,
            other => Self::Unknown(other),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ipl => "iPL",
            Self::Oal => "OAL",
            Self::CommonTest => "CT",
            Self::Exam => "Exam",
            Self::Unknown(_) => "Unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationKind {
    Notification,
    QuickPoll,
    ClassNotify,
    System,
    Unknown(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionType {
    MultipleChoices,
    Dropdown,
    Checkbox,
    FreeText,
    Unknown(i64),
}

impl QuestionType {
    pub fn from_id(id: i64) -> Self {
        match id {
            QUESTION_TYPE_MULTIPLE_CHOICES => Self::MultipleChoices,
            QUESTION_TYPE_DROPDOWN => Self::Dropdown,
            QUESTION_TYPE_CHECKBOX => Self::Checkbox,
            QUESTION_TYPE_FREE_TEXT => Self::FreeText,
            other => Self::Unknown(other),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BiometricType {
    Fingerprint,
    Biometric,
    FaceId,
    None,
    Unknown(i64),
}

impl BiometricType {
    pub fn from_id(id: i64) -> Self {
        match id {
            1 => Self::Fingerprint,
            2 => Self::Biometric,
            3 => Self::FaceId,
            4 => Self::None,
            other => Self::Unknown(other),
        }
    }
}

/// `DataActionRedirection.Out` (0–6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Redirect {
    InvalidLogin,
    Home,
    Attendance,
    ECard,
    BiometricSetup,
    DataAdmin,
    Bypass,
    Unknown(i64),
}

impl Redirect {
    pub fn from_code(code: i64) -> Self {
        match code {
            0 => Self::InvalidLogin,
            1 => Self::Home,
            2 => Self::Attendance,
            3 => Self::ECard,
            4 => Self::BiometricSetup,
            5 => Self::DataAdmin,
            6 => Self::Bypass,
            other => Self::Unknown(other),
        }
    }
}

macro_rules! dto {
    ($(#[$meta:meta])* $name:ident { $($(#[$fmeta:meta])* $field:ident : $ty:ty),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Default, Serialize, Deserialize)]
        #[serde(rename_all = "PascalCase", default)]
        pub struct $name {
            $($(#[$fmeta])* pub $field: $ty),*
        }
    };
}

/// Deserialize an OutSystems record list encoded either as a bare array or as
/// the `{ "List": [...] }` wrapper used by the captured exam-result modules.
mod list_or_wrapped {
    use serde::{Deserialize, Deserializer};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Representation<T> {
        Bare(Vec<T>),
        Wrapped {
            #[serde(rename = "List")]
            list: Vec<T>,
        },
    }

    pub fn deserialize<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
    where
        D: Deserializer<'de>,
        T: Deserialize<'de>,
    {
        Ok(match Representation::deserialize(deserializer)? {
            Representation::Bare(list) | Representation::Wrapped { list } => list,
        })
    }
}

/// `ClassDetailsWithStaffRec.StaffInfo` is declared as a record in the shipped
/// model but is reported as a record list by the action catalogue and can be
/// serialized either way. Accept an array, one record, or the `{ "List": [...] }`
/// wrapper so a single teacher never fails the whole attendance summary.
mod staff_list {
    use serde::{Deserialize, Deserializer};
    use serde_json::Value;

    pub fn deserialize<'de, D, T>(deserializer: D) -> std::result::Result<Vec<T>, D::Error>
    where
        D: Deserializer<'de>,
        T: serde::de::DeserializeOwned,
    {
        let value = Option::<Value>::deserialize(deserializer)?;
        let items = match value {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items,
            Some(Value::Object(mut map)) => match map.remove("List") {
                Some(Value::Array(items)) => items,
                Some(Value::Null) => Vec::new(),
                Some(other) => vec![other],
                None => vec![Value::Object(map)],
            },
            Some(other) => {
                return Err(serde::de::Error::custom(format!(
                    "`StaffInfo` must be a record, array, or List wrapper, got {}",
                    match other {
                        Value::Bool(_) => "boolean",
                        Value::Number(_) => "number",
                        Value::String(_) => "string",
                        _ => "unknown value",
                    }
                )));
            }
        };
        items
            .into_iter()
            .map(|item| serde_json::from_value(item).map_err(serde::de::Error::custom))
            .collect()
    }
}

mod flex_i64 {
    use serde::{Deserialize, Deserializer};
    use serde_json::Value;

    fn integer(value: Value) -> std::result::Result<i64, String> {
        match value {
            Value::Number(number) => number
                .as_i64()
                .ok_or_else(|| format!("number {number} is not an i64")),
            // OutSystems serializes an unset integer as an empty string in the
            // captured notification list (`LinkedId: ""`).
            Value::String(text) if text.trim().is_empty() => Ok(0),
            Value::String(text) => match text.parse::<i64>() {
                Ok(value) => Ok(value),
                Err(error) => match error.kind() {
                    std::num::IntErrorKind::PosOverflow | std::num::IntErrorKind::NegOverflow => {
                        Err(format!("integer string {text:?} is out of range for i64"))
                    }
                    _ => Err(format!("non-numeric string {text:?}")),
                },
            },
            other => Err(format!(
                "expected an integer or numeric string, got {other}"
            )),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> std::result::Result<i64, D::Error>
    where
        D: Deserializer<'de>,
    {
        integer(Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// OutSystems `Decimal` fields arrive as JSON strings in captured responses
/// (`"AttendanceRate": "0.9333…"`). Empty text is the platform default for an
/// unset decimal and maps to 0.0; other non-numeric strings still fail so a
/// malformed value is never silently treated as zero.
mod flex_f64 {
    use serde::{Deserialize, Deserializer};
    use serde_json::Value;

    fn decimal(value: Value) -> std::result::Result<f64, String> {
        match value {
            Value::Number(number) => number
                .as_f64()
                .ok_or_else(|| format!("number {number} is not a finite f64")),
            Value::String(text) if text.trim().is_empty() => Ok(0.0),
            Value::String(text) => text
                .parse::<f64>()
                .map_err(|_| format!("non-numeric decimal string {text:?}")),
            other => Err(format!("expected a decimal or decimal string, got {other}")),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> std::result::Result<f64, D::Error>
    where
        D: Deserializer<'de>,
    {
        decimal(Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// Release flags are declared `Boolean`, but the transport sometimes encodes a
/// platform default as an empty string. Accept real booleans, 0/1 numbers and
/// the usual textual forms; anything else fails so a malformed flag is not
/// silently treated as released.
mod flex_bool {
    use serde::{Deserialize, Deserializer};
    use serde_json::Value;

    fn boolean(value: Value) -> std::result::Result<bool, String> {
        match value {
            Value::Bool(value) => Ok(value),
            Value::Null => Ok(false),
            Value::Number(number) => Ok(number.as_i64().is_some_and(|value| value != 0)),
            Value::String(text) => {
                let text = text.trim();
                if text.is_empty() || text.eq_ignore_ascii_case("false") || text == "0" {
                    Ok(false)
                } else if text.eq_ignore_ascii_case("true") || text == "1" {
                    Ok(true)
                } else {
                    Err(format!(
                        "expected a boolean or boolean string, got {text:?}"
                    ))
                }
            }
            other => Err(format!("expected a boolean, got {other}")),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> std::result::Result<bool, D::Error>
    where
        D: Deserializer<'de>,
    {
        boolean(Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// A record list that tolerates the platform's `null`/missing defaults in
/// addition to the bare-array and `{ "List": [...] }` wrappers.
mod flex_list {
    use serde::{Deserialize, Deserializer};
    use serde_json::Value;

    pub fn deserialize<'de, D, T>(deserializer: D) -> std::result::Result<Vec<T>, D::Error>
    where
        D: Deserializer<'de>,
        T: serde::de::DeserializeOwned,
    {
        let value = Option::<Value>::deserialize(deserializer)?;
        let items = match value {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items,
            Some(Value::Object(mut map)) => match map.remove("List") {
                Some(Value::Array(items)) => items,
                Some(Value::Null) => Vec::new(),
                Some(other) => vec![other],
                None => vec![Value::Object(map)],
            },
            Some(other) => {
                return Err(serde::de::Error::custom(format!(
                    "record list must be an array or List wrapper, got {other}"
                )));
            }
        };
        items
            .into_iter()
            .map(|item| serde_json::from_value(item).map_err(serde::de::Error::custom))
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Identity, card, timetable and modules
// ---------------------------------------------------------------------------

dto!(StudentInfo {
    student_id: String,
    /// OutSystems `BinaryData` serializes as base64 text. Kept as a JSON value
    /// so an unknown server representation never fails closed.
    student_photo: Option<Value>,
    name: String,
    student_number: String,
    student_course: String,
    student_school: String,
    student_barcode: Option<Value>,
    #[serde(flatten)]
    extra: Map<String, Value>,
});

dto!(CardInfo {
    #[serde(rename = "StudentInfo")]
    student: StudentInfo,
    current_date_time: String,
});

dto!(ClassInfo {
    primary_key: String,
    subject: String,
    location: String,
    start_time: String,
    end_time: String,
    class_type_id: i64,
    class_type_label: String,
    seat_no: String,
});

impl ClassInfo {
    pub fn class_type(&self) -> ClassType {
        ClassType::from_id(self.class_type_id)
    }
}

dto!(
    /// `ActionSyncStudentTests` output: the two release flags and the student's
    /// individualised CT and exam rows. Flags and lists are both optional on the
    /// wire; a missing field is the platform default rather than a parse failure.
    StudentTests {
        #[serde(deserialize_with = "flex_bool::deserialize")]
        is_exam_released: bool,
        #[serde(
            rename = "IsCTReleased",
            deserialize_with = "flex_bool::deserialize"
        )]
        is_ct_released: bool,
        #[serde(deserialize_with = "flex_list::deserialize")]
        exam_list: Vec<ClassInfo>,
        #[serde(rename = "CTList", deserialize_with = "flex_list::deserialize")]
        ct_list: Vec<ClassInfo>,
    }
);

// `OSUSR_8CS_STUDENTLOCALCLASSSEMESTER` / `ClassSemesterRec`.
dto!(ClassSemester {
    primary_key: String,
    description: String,
    subject: String,
    facility: String,
    start_date_time: String,
    end_date_time: String,
    is_mon: bool,
    is_tue: bool,
    is_wed: bool,
    is_thurs: bool,
    is_fri: bool,
    is_sat: bool,
    is_sun: bool,
    odd_even_indicator: String,
    is_active: bool,
    module_id: String,
    student_info_id: String,
});

// `Schedules` element of `ActionGetIPLClasses`.
dto!(ClassSemesterModule {
    class_semester: ClassSemester,
    module_id: String,
});

dto!(ModuleListEntry {
    module_primary_key: String,
    description: String,
    #[serde(rename = "HasIPL")]
    has_ipl: bool,
    #[serde(rename = "HasOAL")]
    has_oal: bool,
    is_examinable: bool,
    #[serde(rename = "IsPLP")]
    is_plp: bool,
    /// Fraction (0.0–1.0); captured responses encode it as a decimal string.
    #[serde(deserialize_with = "flex_f64::deserialize")]
    attendance_rate: f64,
    is_excl_attendance: bool,
    /// Fraction (0.0–1.0); empty string means no grade cap.
    #[serde(deserialize_with = "flex_f64::deserialize")]
    grade_cap_attendance_rate: f64,
});

dto!(TermPeriodInfo {
    term_begin_date: String,
    term_end_date: String,
    freeze_date: String,
    grade_cap_date: String,
});

// ---------------------------------------------------------------------------
// Attendance
// ---------------------------------------------------------------------------

dto!(AttendanceInfo {
    attendance_primary_key: String,
    attendance_status_id: i64,
    attendance_status_label: String,
    marked_on: String,
    student_remark: String,
});

dto!(AttendanceStructure {
    attendance_info: AttendanceInfo,
    class_info: ClassInfo,
    #[serde(flatten)]
    extra: Map<String, Value>,
});

dto!(AttendanceInfoOutput {
    attendance_structure: Option<AttendanceStructure>,
    is_student_not_registered: bool,
    has_student_checkin: bool,
    is_success: bool,
});

dto!(ClassAttendance {
    primary_key: String,
    class_description: String,
    start_date_time: String,
    end_date_time: String,
    marked_on: String,
    status_attendance_id: i64,
    status_attendance_label: String,
    has_status_update: bool,
    has_valid_reason: bool,
    is_attend_generate: bool,
    updated_on: String,
});

dto!(StaffInfo {
    staff_name: String,
    staff_email: String,
});

// `ModuleAttendance/ClassDetails/DataActionGetClassDetails2` → `ClassDetails`.
dto!(ClassDetails {
    description: String,
    module_id: String,
    start_date_time: String,
    end_date_time: String,
    location: String,
    updated_on: String,
    student_attendance_id: String,
    attendance_status_id: i64,
    attendance_status_label: String,
    student_remark: String,
    has_approved_leave: bool,
    #[serde(default, deserialize_with = "staff_list::deserialize")]
    staff_info: Vec<StaffInfo>,
});

// `DataActionGetAttendanceList` wraps the rows in `List: { List: [...] }` and
// reports the module percentage separately from the row statuses.
dto!(ClassAttendanceList {
    list: Vec<ClassAttendance>,
});

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ModuleAttendance {
    pub list: ClassAttendanceList,
    /// Fraction (0.0–1.0) from the captured module response.
    #[serde(deserialize_with = "flex_f64::deserialize")]
    pub percentage: f64,
    pub calculated_on: String,
    pub period: String,
    #[serde(rename = "FT2026Jan")]
    pub ft_2026_jan: bool,
}

dto!(AttendanceStatus {
    id: i64,
    label: String,
    order: i64,
    description: String,
    is_active: bool,
});

// ---------------------------------------------------------------------------
// Notifications and quick polls
// ---------------------------------------------------------------------------

dto!(Notification {
    #[serde(deserialize_with = "flex_i64::deserialize")]
    id: i64,
    #[serde(deserialize_with = "flex_i64::deserialize")]
    notification_type_id: i64,
    #[serde(deserialize_with = "flex_i64::deserialize")]
    linked_id: i64,
    title: String,
    body: String,
    is_mandatory: bool,
    start_date_time: String,
    end_date_time: String,
    #[serde(deserialize_with = "flex_i64::deserialize")]
    notification_status_id: i64,
    is_report_generated: bool,
    generate_error_on: String,
    #[serde(rename = "IsBlockNPGo")]
    is_block_npgo: bool,
    /// Captured list responses spell this `CreatedBy_UserId`.
    #[serde(rename = "CreatedBy_UserId", deserialize_with = "flex_i64::deserialize")]
    created_by_user_id: i64,
    created_by: String,
    created_on: String,
    updated_by: String,
    updated_on: String,
    #[serde(flatten)]
    extra: Map<String, Value>,
});

impl Notification {
    pub fn kind(&self) -> NotificationKind {
        match self.notification_type_id {
            NOTIFICATION_TYPE_NOTIFICATION => NotificationKind::Notification,
            NOTIFICATION_TYPE_QUICK_POLL => NotificationKind::QuickPoll,
            NOTIFICATION_TYPE_CLASS => NotificationKind::ClassNotify,
            NOTIFICATION_TYPE_SYSTEM => NotificationKind::System,
            other => NotificationKind::Unknown(other),
        }
    }
}

// Per-student read/acknowledge state nested in a captured notification list
// row. The server spells the acknowledge flag `HasAcknowlegdedNotification`
// (missing an `e`), which the rename preserves exactly.
dto!(NotificationStudent {
    #[serde(deserialize_with = "flex_i64::deserialize")]
    id: i64,
    #[serde(deserialize_with = "flex_i64::deserialize")]
    notification_id: i64,
    student_id: String,
    #[serde(rename = "HasAcknowlegdedNotification")]
    has_acknowlegded_notification: bool,
    acknowledge_on: String,
    notification_is_opened: bool,
    created_by: String,
    created_on: String,
    updated_by: String,
    updated_on: String,
});

// One `NotificationStudentNotificationRecordRec` from
// `DataActionGetNotificationList`. The captured list wraps each row as
// `{ NotificationStudent, Notification }`, not a flat notification.
dto!(NotificationListEntry {
    notification_student: NotificationStudent,
    notification: Notification,
});

dto!(QuickPollQuestion {
    #[serde(deserialize_with = "flex_i64::deserialize")]
    id: i64,
    #[serde(deserialize_with = "flex_i64::deserialize")]
    notification_id: i64,
    question_value: String,
    #[serde(deserialize_with = "flex_i64::deserialize")]
    question_type_id: i64,
    #[serde(deserialize_with = "flex_i64::deserialize")]
    order: i64,
    #[serde(flatten)]
    extra: Map<String, Value>,
});

impl QuickPollQuestion {
    pub fn question_type(&self) -> QuestionType {
        QuestionType::from_id(self.question_type_id)
    }
}

dto!(QuickPollAnswerOption {
    #[serde(deserialize_with = "flex_i64::deserialize")]
    id: i64,
    #[serde(deserialize_with = "flex_i64::deserialize")]
    question_id: i64,
    value: String,
    #[serde(deserialize_with = "flex_i64::deserialize")]
    order: i64,
    #[serde(flatten)]
    extra: Map<String, Value>,
});

dto!(QuickPollAnswer {
    #[serde(deserialize_with = "flex_i64::deserialize")]
    answer_id: i64,
    value: String,
    is_selected: bool,
});

dto!(QuickPollQuestionList {
    questions: Vec<QuickPollQuestion>,
    answer_option_list: Vec<QuickPollAnswerOption>,
});

dto!(QuickPollResponse {
    #[serde(deserialize_with = "flex_i64::deserialize")]
    notification_id: i64,
    #[serde(deserialize_with = "flex_i64::deserialize")]
    question_id: i64,
    answer_list: Vec<QuickPollAnswer>,
    has_error: bool,
});

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct NotificationDetails {
    pub notification: Option<Notification>,
    pub quick_poll: Vec<QuickPollQuestionList>,
}

// ---------------------------------------------------------------------------
// PCM2: exam results, fees, MC and enrolment
// ---------------------------------------------------------------------------

dto!(ExamResultItem {
    career: String,
    program_description: String,
    exam_date_display: String,
    #[serde(rename = "CurrGPA")]
    curr_gpa: String,
    #[serde(rename = "CumGPA")]
    cum_gpa: String,
    #[serde(rename = "GradGPA")]
    grad_gpa: String,
    sem_credits_obtained: String,
    sem_of_study: String,
    result: String,
    posting_result: String,
    #[serde(default, deserialize_with = "list_or_wrapped::deserialize")]
    modules: Vec<ModuleResultItem>,
});

dto!(ModuleResultItem {
    #[serde(rename = "ModuleID")]
    module_id: String,
    subject: String,
    catalogue: String,
    class_section: String,
    module_name: String,
    credits: String,
    attempts: String,
    grade: String,
    supp_grade: String,
    remarks: String,
});

dto!(ExamResultData {
    term: String,
    exam_results: Vec<ExamResultItem>,
});

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ExamResults {
    pub exam_result_data: ExamResultData,
    pub error_msg: String,
    pub important_notes: Vec<ExamImportantNote>,
}

dto!(ExamImportantNote {
    note: String,
    #[serde(flatten)]
    extra: Map<String, Value>,
});

dto!(OutstandingFeeError {
    error_message: String,
    has_error: bool,
});

dto!(OutstandingFee {
    total_outstanding: String,
    description: String,
    error: OutstandingFeeError,
});

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct OutstandingBalance {
    pub make_payment_url: String,
    pub outstanding_fee: OutstandingFee,
}

dto!(EnrolmentRetrievalInput {
    id_type: String,
    nric: String,
    dob: String,
    email: String,
});

dto!(GetStudentMobileNumberResponse {
    is_successful: bool,
    error_message: String,
    phone_number: String,
});

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct MobileLookup {
    pub encrypted_request_value: String,
    pub get_student_mobile_number_response: GetStudentMobileNumberResponse,
}

dto!(OtpScreenControls {
    mobile_number: String,
    is_otp_expired: bool,
});

dto!(OtpSendResult {
    is_success: bool,
    error_message: String,
    session_expired: bool,
    value: Option<Value>,
});

dto!(OtpValidateResult {
    is_valid_otp: bool,
    error_message: String,
    session_expired: bool,
    #[serde(rename = "isOTPEmpty")]
    is_otp_empty: bool,
});

dto!(EnrolmentDocument {
    binary_data: Option<Value>,
    session_expired: bool,
    #[serde(flatten)]
    extra: Map<String, Value>,
});

dto!(OtpDuration { value: i64 });

// ---------------------------------------------------------------------------
// Session, sync and infrastructure
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LoginScreenData {
    pub has_message: bool,
    pub maintenance_message: String,
    #[serde(rename = "SSOAuthConfigured")]
    pub sso_auth_configured: bool,
    pub url: String,
    #[serde(rename = "ForgotPwdURL")]
    pub forgot_pwd_url: String,
    #[serde(rename = "EnrolmentCTA")]
    pub enrolment_cta: bool,
    #[serde(rename = "FAQURL")]
    pub faq_url: String,
    #[serde(rename = "SP_BiometricRetryNo")]
    pub biometric_retry_no: i64,
    #[serde(rename = "FT2026Jan")]
    pub ft_2026_jan: bool,
    #[serde(rename = "FT_CR001_Part2")]
    pub ft_cr001_part2: bool,
}

dto!(RedirectInfo {
    out: i64,
    error_message: String,
    has_blocked_notification: bool,
});

dto!(UserInfo {
    user_name: String,
    #[serde(rename = "IsSAMLAuthConfigured")]
    is_saml_auth_configured: bool,
});

dto!(RoleInfo { name: String });

dto!(FinishDateTimeInfo {
    finish_date_time: String,
    name: String,
});

dto!(MinVersion { value: String });

dto!(BlockNotification {
    has_block_notification: bool,
});

// `NPGo_BL.model$StudentNotificationReminderRec` (exact attributes, Home screen).
dto!(StudentNotificationReminder {
    notification_type_label: String,
    #[serde(deserialize_with = "flex_i64::deserialize")]
    notification_id: i64,
    #[serde(rename = "IsBlockedNPGo")]
    is_blocked_npgo: bool,
    show_popup: bool,
    has_unread_notification: bool,
});

dto!(UserNotificationToken {
    id: i64,
    user_id: i64,
    device_id: String,
    token: String,
    last_updated_on: String,
});

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_partial_and_unknown_fields() {
        let module: ModuleListEntry = serde_json::from_value(json!({
            "ModulePrimaryKey": "m1", "Description": "Math", "HasIPL": true,
            "HasOAL": false, "IsPLP": true, "FutureField": {"x": 1}
        }))
        .unwrap();
        assert!(module.has_ipl && module.is_plp);
        assert_eq!(module.attendance_rate, 0.0);
        assert_eq!(class_type(1), ClassType::Ipl);
    }

    fn class_type(id: i64) -> ClassType {
        ClassType::from_id(id)
    }

    #[test]
    fn student_tests_parse_flags_lists_and_defaults() {
        let tests: StudentTests = serde_json::from_value(json!({
            "IsExamReleased": true,
            "IsCTReleased": "false",
            "ExamList": [{
                "PrimaryKey": "exam-1",
                "Subject": "DATA STRUCTURES",
                "Location": "BLK 37 # 04-02",
                "StartTime": "2026-12-01T01:00:00Z",
                "EndTime": "2026-12-01T03:00:00Z",
                "ClassTypeId": 4,
                "ClassTypeLabel": "Exam",
                "SeatNo": "S12"
            }],
            "CTList": {"List": [{
                "PrimaryKey": "ct-1",
                "Subject": "CYBER OPS",
                "Location": "BLK 1 # 02-01",
                "StartTime": "2026-11-30T02:00:00Z",
                "EndTime": "2026-11-30T03:00:00Z",
                "ClassTypeId": 3,
                "ClassTypeLabel": "CT",
                "SeatNo": "C07"
            }]}
        }))
        .unwrap();
        assert!(tests.is_exam_released);
        assert!(!tests.is_ct_released);
        assert_eq!(tests.exam_list.len(), 1);
        assert_eq!(tests.exam_list[0].primary_key, "exam-1");
        assert_eq!(tests.exam_list[0].class_type(), ClassType::Exam);
        assert_eq!(tests.ct_list.len(), 1);
        assert_eq!(tests.ct_list[0].primary_key, "ct-1");
        assert_eq!(tests.ct_list[0].class_type(), ClassType::CommonTest);

        // Every field is optional on the wire; a partial or `null` payload is
        // the platform default, not a parse failure.
        let defaults: StudentTests = serde_json::from_value(json!({
            "IsExamReleased": "",
            "ExamList": null
        }))
        .unwrap();
        assert!(!defaults.is_exam_released);
        assert!(!defaults.is_ct_released);
        assert!(defaults.exam_list.is_empty());
        assert!(defaults.ct_list.is_empty());

        let empty: StudentTests = serde_json::from_value(json!({})).unwrap();
        assert!(!empty.is_exam_released && !empty.is_ct_released);
        assert!(empty.exam_list.is_empty() && empty.ct_list.is_empty());

        // A malformed flag still fails instead of pretending it is released.
        assert!(
            serde_json::from_value::<StudentTests>(json!({
                "IsExamReleased": "maybe"
            }))
            .is_err()
        );
    }

    #[test]
    fn outstanding_fee_error_is_a_record_not_a_string() {
        let fee: OutstandingFee = serde_json::from_value(json!({
            "TotalOutstanding": "1234.56",
            "Description": "Semester fees",
            "Error": {"ErrorMessage": "No outstanding fee", "hasError": false}
        }))
        .unwrap();
        assert_eq!(fee.total_outstanding, "1234.56");
        assert_eq!(fee.error.error_message, "No outstanding fee");
        assert!(!fee.error.has_error);
    }

    #[test]
    fn preserves_server_field_spelling() {
        let exam: ExamResultItem = serde_json::from_value(json!({
            "ModuleID": "CS101", "CumGPA": "3.5", "GradGPA": "3.4"
        }))
        .unwrap_or_default();
        let item: ModuleResultItem = serde_json::from_value(json!({"ModuleID": "CS101"})).unwrap();
        assert_eq!(item.module_id, "CS101");
        assert_eq!(exam.curr_gpa, "");
        let otp: OtpValidateResult =
            serde_json::from_value(json!({"isOTPEmpty": true, "SessionExpired": false})).unwrap();
        assert!(otp.is_otp_empty);
    }

    #[test]
    fn routes_and_enums() {
        assert_eq!(Redirect::from_code(6), Redirect::Bypass);
        assert_eq!(QuestionType::from_id(4), QuestionType::FreeText);
        assert_eq!(BiometricType::from_id(3), BiometricType::FaceId);
    }

    #[test]
    fn home_and_notification_ids_accept_numbers_and_numeric_strings() {
        for raw in [json!(0), json!("0")] {
            let reminder: StudentNotificationReminder = serde_json::from_value(json!({
                "NotificationTypeLabel": "Reminder",
                "NotificationId": raw,
                "IsBlockedNPGo": false,
                "ShowPopup": true,
                "HasUnreadNotification": false
            }))
            .unwrap();
            assert_eq!(reminder.notification_id, 0);
            assert!(reminder.show_popup && !reminder.has_unread_notification);
        }

        let notification: Notification = serde_json::from_value(json!({
            "Id": "12", "NotificationTypeId": 2,
            "NotificationStatusId": "4", "CreatedBy_UserId": "9"
        }))
        .unwrap();
        assert_eq!(notification.id, 12);
        assert_eq!(notification.kind(), NotificationKind::QuickPoll);
        assert_eq!(
            notification.linked_id, 0,
            "missing numeric fields still default"
        );
        assert_eq!(notification.notification_status_id, 4);
        assert_eq!(notification.created_by_user_id, 9);

        let details: NotificationDetails = serde_json::from_value(json!({
            "QuickPoll": [{
                "Questions": [{
                    "Id": "1", "NotificationId": "12", "QuestionTypeId": "1", "Order": "0"
                }],
                "AnswerOptionList": [{
                    "Id": "2", "QuestionId": "1", "Order": "1"
                }]
            }]
        }))
        .unwrap();
        let poll = &details.quick_poll[0];
        assert_eq!(poll.questions[0].id, 1);
        assert_eq!(poll.questions[0].notification_id, 12);
        assert_eq!(
            poll.questions[0].question_type(),
            QuestionType::MultipleChoices
        );
        assert_eq!(poll.questions[0].order, 0);
        assert_eq!(poll.answer_option_list[0].question_id, 1);
        assert_eq!(poll.answer_option_list[0].order, 1);

        let answer: QuickPollAnswer =
            serde_json::from_value(json!({"AnswerId": "7", "Value": "yes"})).unwrap();
        assert_eq!(answer.answer_id, 7);
        let response: QuickPollResponse = serde_json::from_value(json!({
            "NotificationId": "12", "QuestionId": "1"
        }))
        .unwrap();
        assert_eq!(response.notification_id, 12);
        assert_eq!(response.question_id, 1);
    }

    #[test]
    fn captured_module_and_attendance_decimals_parse_from_strings() {
        // Exact shape from work/reports/web-capture/bodies/ActionSyncModuleList_PL.
        let module: ModuleListEntry = serde_json::from_value(json!({
            "ModulePrimaryKey": "0138451_COTICSF",
            "Description": "CYBER OPS & THREAT INTEL",
            "HasIPL": true,
            "HasOAL": true,
            "IsExaminable": false,
            "IsPLP": false,
            "AttendanceRate": "0.9333333333333333333333333333",
            "IsExclAttendance": false,
            "GradeCapAttendanceRate": ""
        }))
        .unwrap();
        assert!((module.attendance_rate - 0.9333333333333333).abs() < 1e-12);
        assert_eq!(module.grade_cap_attendance_rate, 0.0);

        // Exact wrapper and row shape from DataActionGetAttendanceList.
        let attendance: ModuleAttendance = serde_json::from_value(json!({
            "List": {"List": [{
                "PrimaryKey": "6650013845P015722113/11/2026 10:00:00",
                "ClassDescription": "CYBER OPS & THREAT INTEL",
                "StartDateTime": "2026-11-13T02:00:00Z",
                "EndDateTime": "2026-11-13T04:00:00Z",
                "MarkedOn": "2026-11-13T01:42:32Z",
                "StatusAttendanceId": 4,
                "StatusAttendanceLabel": "Present",
                "HasStatusUpdate": false,
                "HasValidReason": false,
                "IsAttendGenerate": true,
                "UpdatedOn": "2026-11-24T16:01:05Z"
            }]},
            "Percentage": "1",
            "CalculatedOn": "2026-11-24T16:01:05Z",
            "Period": "Semester: 19 Oct 2026 - 12 Mar 2027",
            "FT2026Jan": true
        }))
        .unwrap();
        assert_eq!(attendance.list.list.len(), 1);
        assert_eq!(attendance.list.list[0].status_attendance_label, "Present");
        assert_eq!(attendance.percentage, 1.0);
        assert!(attendance.ft_2026_jan);
    }

    #[test]
    fn class_details_parse_module_id_and_nested_staff_list() {
        let details: ClassDetails = serde_json::from_value(json!({
            "Description": "CYBER OPS & THREAT INTEL",
            "ModuleId": "0138451_COTICSF",
            "StartDateTime": "2026-11-13T02:00:00Z",
            "EndDateTime": "2026-11-13T04:00:00Z",
            "Location": "BLK 37 # 04-02",
            "UpdatedOn": "2026-11-13T03:59:00Z",
            "StudentAttendanceId": "6650013845P015722113/11/2026 10:00:00",
            "AttendanceStatusId": 3,
            "AttendanceStatusLabel": "Late",
            "StudentRemark": "Bus delay",
            "HasApprovedLeave": false,
            "StaffInfo": [
                {"StaffName": "Ms Ada Lee", "StaffEmail": "ada.lee@np.edu.sg"},
                {"StaffName": "Mr Bo Tan", "StaffEmail": "bo.tan@np.edu.sg"}
            ]
        }))
        .unwrap();
        assert_eq!(details.module_id, "0138451_COTICSF");
        assert_eq!(details.attendance_status_label, "Late");
        assert_eq!(details.staff_info.len(), 2);
        assert_eq!(details.staff_info[0].staff_name, "Ms Ada Lee");
        assert_eq!(details.staff_info[1].staff_email, "bo.tan@np.edu.sg");

        // The shipped model declares StaffInfo as one record; the action
        // catalogue reports a record list. Both wire shapes are accepted.
        let single: ClassDetails = serde_json::from_value(json!({
            "ModuleId": "m1",
            "StaffInfo": {"StaffName": "Ms Ada Lee", "StaffEmail": "ada.lee@np.edu.sg"}
        }))
        .unwrap();
        assert_eq!(single.staff_info.len(), 1);
        assert_eq!(single.staff_info[0].staff_name, "Ms Ada Lee");

        let missing: ClassDetails =
            serde_json::from_value(json!({"ModuleId": "m1", "StaffInfo": null})).unwrap();
        assert!(missing.staff_info.is_empty());
    }

    #[test]
    fn captured_notification_list_row_parses_nested_student_and_notification() {
        // Exact shape from PCM2/Notification/DataActionGetNotificationList.
        let entry: NotificationListEntry = serde_json::from_value(json!({
            "NotificationStudent": {
                "Id": "0",
                "NotificationId": "0",
                "StudentId": "",
                "HasAcknowlegdedNotification": false,
                "AcknowledgeOn": "1900-01-01T00:00:00",
                "NotificationIsOpened": true,
                "CreatedBy": "",
                "CreatedOn": "1900-01-01T00:00:00",
                "UpdatedBy": "",
                "UpdatedOn": "1900-01-01T00:00:00"
            },
            "Notification": {
                "Id": "0",
                "NotificationTypeId": 0,
                "LinkedId": "",
                "Title": "Orientation",
                "Body": "Welcome",
                "IsMandatory": false,
                "StartDateTime": "1900-01-01T00:00:00",
                "EndDateTime": "1900-01-01T00:00:00",
                "NotificationStatusId": 0,
                "IsReportGenerated": false,
                "GenerateErrorOn": "1900-01-01T00:00:00",
                "IsBlockNPGo": false,
                "CreatedBy_UserId": 0,
                "CreatedBy": "",
                "CreatedOn": "1900-01-01T00:00:00",
                "UpdatedBy": "",
                "UpdatedOn": "1900-01-01T00:00:00"
            }
        }))
        .unwrap();
        assert_eq!(entry.notification.title, "Orientation");
        assert!(entry.notification_student.notification_is_opened);
        assert!(!entry.notification_student.has_acknowlegded_notification);
    }

    #[test]
    fn numeric_string_fields_reject_non_numeric_and_out_of_range_values() {
        // serde's from_value does not prefix the field name; the reason is what
        // the DTO boundary reports (the API parser adds the DTO context).
        for (bad, reason) in [
            (json!("not-a-number"), "non-numeric string"),
            (json!("0.5"), "non-numeric string"),
            (json!(true), "expected an integer or numeric string"),
            (json!(null), "expected an integer or numeric string"),
            (json!(1.5), "is not an i64"),
        ] {
            let error = serde_json::from_value::<StudentNotificationReminder>(json!({
                "NotificationId": bad
            }))
            .unwrap_err();
            assert!(
                error.to_string().contains(reason),
                "unexpected error for field: {error}"
            );
        }
        let error = serde_json::from_value::<StudentNotificationReminder>(json!({
            "NotificationId": "999999999999999999999999"
        }))
        .unwrap_err();
        assert!(error.to_string().contains("out of range for i64"));
    }
}
