//! Typed medical certificate screen services. Never persist a draft or attachment.
use std::{path::Path, time::Duration};

use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE},
};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};

use crate::api::{ApiClient, MC_LIST_NPAL, MC_LIST_NPGO, validate_variables};
use crate::error::{Error, Result, WEB_PAGE_RESPONSE};
use crate::model::StudentInfo;

const FILTERS: &str = "MCListPage/DataActionGet_FilterStatus_Dropdown";
const DETAIL: &str = "MCViewPage/DataActionGetNPGo_MCDetails";
const NPAL_REASONS: &str = "MCView_NPAL/DataActionGetAbsenceReason";
/// The view widget downloads the selected NPAL attachment by student +
/// transaction + server filename.
const NPAL_DOWNLOAD: &str = "MCView_NPAL/ActionMC_DownloadAttachment";
/// The NPGo detail widget downloads the leave application's local attachment.
const NPGO_DOWNLOAD: &str = "MCView_NPGo/ActionDownload_Local_MCAttachment";
const DROPDOWNS: &str = "MCEditPage/DataActionGetDropdownValues";
const EDIT_FLAG: &str = "MCEditPage/DataActionGetFeatureToggle";
const SUMMARY_FLAG: &str = "MCSummaryPage/DataActionGetFeatureToggle";
const VALIDATE: &str = "ActionValidateMCPartial";
const CREATE: &str = "MCEditPage/ActionMC_ValidateAndCreate";
const SCAN: &str = "MCSummaryPage/ActionMC_ScanFileAndSubmit";
const EDIT_VIEW: &str = "PCM2.MCEditPage";
const DETAIL_VIEW: &str = "PCM2.MCViewPage";
const NULL_DATE: &str = "1900-01-01";
const NULL_DATETIME: &str = "1900-01-01T00:00:00";
/// The shipped summary page calls scan/submit with a 60-second timeout.
pub const MC_SCAN_TIMEOUT: Duration = Duration::from_secs(60);
/// One attachment, at most 2 MB (decoded bytes).
pub const MC_MAX_BYTES: usize = 2 * 1024 * 1024;

macro_rules! record {
    ($name:ident { $($(#[$attr:meta])* $field:ident: $type:ty),* $(,)? }) => {
        #[derive(Clone, Default, Deserialize, Serialize)]
        #[serde(default, rename_all = "PascalCase")]
        pub struct $name { $($(#[$attr])* pub $field: $type),* }
    };
}

fn text_number<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    match Value::deserialize(d)? {
        Value::String(text) => Ok(text),
        Value::Number(number) => Ok(number.to_string()),
        _ => Err(serde::de::Error::custom("expected a numeric identifier")),
    }
}

// OutSystems' server converter writes LongInteger values as JSON text, while
// some responses may also carry a number. Keep the tolerant string
// representation and serialize it back as the server's declared text form.
record!(McApplication {
    #[serde(deserialize_with = "text_number")]
    id: String,
    student_id: String,
    student_name: String,
    absence_reason_code: String,
    absence_reason_description: String,
    #[serde(rename = "AbsenceReasonIsMC")]
    absence_reason_is_mc: bool,
    start_date: String,
    end_date: String,
    duration: i64,
    #[serde(rename = "MCNumber")]
    mc_number: String,
    clinic_tel_number: String,
    date_of_issued: String,
    #[serde(rename = "ClinicName_Remarks")]
    clinic_name_remarks: String,
    absence_from_code: String,
    absence_from_description: String,
    leave_application_status_id: i64,
    approval_rejection_remarks: String,
    #[serde(rename = "SumissionDateTime")]
    submission_date_time: String,
    created_on: String,
    created_by: i64,
    updated_on: String,
    updated_by: i64,
});

record!(McAttachment {
    #[serde(deserialize_with = "text_number")]
    id: String,
    #[serde(deserialize_with = "text_number")]
    leave_application_id: String,
    file_type: String,
    #[serde(deserialize_with = "text_number")]
    file_size: String,
    file_name: String,
    blob_name: String,
    created_on: String,
    created_by: i64,
    updated_on: String,
    updated_by: i64,
});

record!(McStatus {
    id: i64,
    label: String,
    order: i64,
    #[serde(rename = "Is_Active")]
    is_active: bool,
    #[serde(rename = "ShowInNPGo")]
    show_in_npgo: bool,
});

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct McNpgoRow {
    pub leave_application: McApplication,
    pub leave_application_status: McStatus,
}

record!(McNpalRow {
    transaction_number: String,
    term: String,
    #[serde(rename = "MCStartDate")]
    mc_start_date: String,
    #[serde(rename = "MCEndDate")]
    mc_end_date: String,
    absent_reason_code: String,
    absent_reason_desc: String,
    approval_status: String,
    approved_reject_reason: String,
    #[serde(rename = "MCNumber")]
    mc_number: String,
    telephone_number: String,
    absent_from_code: String,
    absent_from_desc: String,
    date_issued: String,
    clinic_name: String,
    submission_date: String,
    submission_time: String,
    filename: String,
});

#[derive(Clone)]
pub enum McDetail {
    Npgo(McNpgoRow, Vec<McAttachment>),
    Npal(McNpalRow),
}

/// One downloaded attachment held only in memory until the system save dialog
/// returns. The file name and media type are metadata, never document content.
#[derive(Clone)]
pub struct McDownload {
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// Attachment bytes and the server file name never enter diagnostics.
impl std::fmt::Debug for McDownload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McDownload")
            .field("mime", &self.mime)
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum McTab {
    #[default]
    Approval,
    Submission,
}

impl McTab {
    fn wire(self) -> &'static str {
        match self {
            Self::Approval => "1",
            Self::Submission => "2",
        }
    }
}

#[derive(Clone, Default)]
pub struct McFilters {
    pub start_date: String,
    pub end_date: String,
    pub status: String,
}

#[derive(Default)]
pub struct McLists {
    pub npgo: Vec<McNpgoRow>,
    pub npal: Vec<McNpalRow>,
    /// NPGo submission-list failure; an NPAL response may still be usable.
    pub npgo_error: Option<String>,
    /// NPAL application-level failure; an NPGo response may still be usable.
    pub npal_error: Option<String>,
    pub statuses: Vec<String>,
}

record!(McOption {
    field_value: String,
    description: String,
    #[serde(rename = "MCIndicator")]
    mc_indicator: bool,
    notes: String,
});

#[derive(Default)]
pub struct McDropdowns {
    pub reasons: Vec<McOption>,
    pub absence_from: Vec<McOption>,
}

#[derive(Deserialize)]
pub struct McFeatureToggle {
    #[serde(rename = "FT_CR001_Part2")]
    pub partial_validation: bool,
    #[serde(rename = "FT2026JanIsOn", default)]
    pub january_2026: bool,
    #[serde(default)]
    guid: String,
}

pub struct McFormOptions {
    pub dropdowns: McDropdowns,
    pub toggle: McFeatureToggle,
}

/// Debug output and queued commands must never include file bytes or names.
pub struct McFile {
    name: String,
    bytes: Vec<u8>,
}

impl McFile {
    pub fn new(name: String, bytes: Vec<u8>) -> Result<Self> {
        if bytes.is_empty() || bytes.len() > MC_MAX_BYTES {
            return Err(Error::Other("Choose a non-empty file up to 2 MB.".into()));
        }
        let extension = Path::new(&name)
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let valid = match extension.as_str() {
            "jpg" | "jpeg" => bytes.starts_with(&[0xff, 0xd8, 0xff]),
            "pdf" => bytes.starts_with(b"%PDF-"),
            _ => false,
        };
        if !valid {
            return Err(Error::Other("Choose a valid JPG, JPEG or PDF file.".into()));
        }
        Ok(Self { name, bytes })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

#[derive(Default)]
pub struct McDraft {
    pub reason: String,
    pub absence_from: String,
    pub start: String,
    pub end: String,
    pub issued: String,
    pub number: String,
    pub phone: String,
    pub clinic_remarks: String,
    pub non_singapore_phone: bool,
    pub declared: bool,
}

impl McDraft {
    pub fn duration(&self) -> Option<i64> {
        let days = (parse_date(&self.end)? - parse_date(&self.start)?).num_days() + 1;
        (days > 0).then_some(days)
    }

    pub fn prepare(&self, options: &McDropdowns) -> Result<McApplication> {
        let reason = find_option(&options.reasons, &self.reason, "an absence reason")?;
        let from = find_option(
            &options.absence_from,
            &self.absence_from,
            "an absence-from option",
        )?;
        let duration = self.duration().ok_or_else(|| {
            Error::Other(
                "Enter valid start and end dates (YYYY-MM-DD), with end on or after start.".into(),
            )
        })?;
        let issued = if reason.mc_indicator {
            let issued = parse_date(&self.issued)
                .ok_or_else(|| Error::Other("Enter a valid date of issue (YYYY-MM-DD).".into()))?;
            if Some(issued) > parse_date(&self.end) {
                return Err(Error::Other(
                    "Date of issue must not be after the end date.".into(),
                ));
            }
            if self.number.trim().is_empty()
                || self.number.chars().count() > 20
                || self.phone.trim().is_empty()
            {
                return Err(Error::Other(
                    "Enter an MC number (up to 20 characters) and clinic phone number.".into(),
                ));
            }
            issued.to_string()
        } else {
            NULL_DATE.into()
        };
        if self.clinic_remarks.trim().is_empty() || !self.declared {
            return Err(Error::Other(
                "Enter the clinic name or remarks and confirm the declaration.".into(),
            ));
        }
        Ok(McApplication {
            absence_reason_code: reason.field_value.clone(),
            absence_reason_description: reason.description.clone(),
            absence_reason_is_mc: reason.mc_indicator,
            start_date: self.start.clone(),
            end_date: self.end.clone(),
            duration,
            mc_number: if reason.mc_indicator {
                self.number.trim().into()
            } else {
                String::new()
            },
            clinic_tel_number: if reason.mc_indicator {
                self.phone.trim().into()
            } else {
                String::new()
            },
            date_of_issued: issued,
            clinic_name_remarks: self.clinic_remarks.trim().into(),
            absence_from_code: from.field_value.clone(),
            absence_from_description: from.description.clone(),
            ..empty_application()
        })
    }
}

fn parse_date(s: &str) -> Option<NaiveDate> {
    let date = NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
    (date.to_string() == s && s.len() == 10 && s != NULL_DATE).then_some(date)
}

fn find_option<'a>(list: &'a [McOption], value: &str, label: &str) -> Result<&'a McOption> {
    list.iter()
        .find(|option| !value.is_empty() && option.field_value == value)
        .ok_or_else(|| Error::Other(format!("Choose {label}.")))
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Validation {
    is_success: bool,
    #[serde(default)]
    error_message: String,
    #[serde(default)]
    is_file_error: bool,
    #[serde(rename = "guid", default)]
    guid: String,
    #[serde(default)]
    file_type: String,
    #[serde(default)]
    file_size: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Created {
    is_success: bool,
    #[serde(default)]
    error_message: String,
    #[serde(default)]
    is_file_error: bool,
    #[serde(deserialize_with = "text_number", default)]
    leave_application_id: String,
}

pub struct ValidatedMc {
    application: McApplication,
    file_name: String,
    base64: String,
    validation: Validation,
    is_singapore: bool,
}

#[derive(Clone)]
pub struct PendingMc {
    id: String,
    application: McApplication,
    attachment: McAttachment,
}

impl PendingMc {
    pub fn application(&self) -> &McApplication {
        &self.application
    }

    pub fn attachment(&self) -> &McAttachment {
        &self.attachment
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct McScanResult {
    pub is_success: bool,
    pub is_allowed: bool,
    #[serde(default)]
    pub err_msg: String,
}

fn empty_application() -> McApplication {
    McApplication {
        id: "0".into(),
        start_date: NULL_DATE.into(),
        end_date: NULL_DATE.into(),
        date_of_issued: NULL_DATE.into(),
        submission_date_time: NULL_DATETIME.into(),
        created_on: NULL_DATETIME.into(),
        updated_on: NULL_DATETIME.into(),
        ..Default::default()
    }
}

fn empty_attachment() -> McAttachment {
    McAttachment {
        id: "0".into(),
        leave_application_id: "0".into(),
        file_size: "0".into(),
        created_on: NULL_DATETIME.into(),
        updated_on: NULL_DATETIME.into(),
        ..Default::default()
    }
}

fn edit_variables(student: &StudentInfo) -> Value {
    let mut local = json!(empty_application());
    let local_fields = local.as_object_mut().expect("application is a record");
    for field in ["CreatedOn", "CreatedBy", "UpdatedOn", "UpdatedBy"] {
        local_fields.remove(field);
    }
    local_fields.extend(object(
        json!({"FileType":"", "FileSize":0, "FileName":"", "BinaryData":"", "BlobName":""}),
    ));
    json!({"McLeaveApplicationId":"0", "LeaveApplicationRecord":empty_application(),
        "LeaveApplicationAttachment":empty_attachment(), "AbsenceFromNote":"", "File":"",
        "PhoneVariable":"", "IsSingapore":true, "MCLeaveApplicationRecord":local,
        "GetStudentInfo": student_aggregate(student)})
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => unreachable!("internal MC request is a record"),
    }
}

fn field(data: Value, key: &'static str) -> Result<Value> {
    match data {
        Value::Object(mut map) => map.remove(key).ok_or(Error::MissingField(key)),
        _ => Err(Error::MissingField(key)),
    }
}

fn decode<T: DeserializeOwned>(data: Value, context: &'static str) -> Result<T> {
    // serde errors can quote input values; keep private fields out of diagnostics.
    serde_json::from_value(data).map_err(|_| Error::Unverified(format!("invalid {context} shape")))
}

fn list<T: DeserializeOwned>(data: Value, key: &'static str) -> Result<Vec<T>> {
    decode_list(field(data, key)?, key)
}

fn nested_list<T: DeserializeOwned>(
    data: Value,
    key: &'static str,
    item: &'static str,
) -> Result<Vec<T>> {
    decode_items(field(data, key)?, item)
}

/// Record lists appear either as a bare JSON array or as `{ "List": [...] }`.
/// Accept both because the static catalogue names the aggregate but does not
/// determine how the deployment serialises an empty list.
fn decode_list<T: DeserializeOwned>(value: Value, context: &'static str) -> Result<Vec<T>> {
    let rows = match value {
        Value::Null => Vec::new(),
        Value::Array(rows) => rows,
        Value::Object(mut map) => match map.remove("List") {
            Some(Value::Array(rows)) => rows,
            _ => return Err(Error::MissingField("List")),
        },
        _ => return Err(Error::MissingField("List")),
    };
    rows.into_iter().map(|row| decode(row, context)).collect()
}

fn decode_items<T: DeserializeOwned>(value: Value, item: &'static str) -> Result<Vec<T>> {
    decode_list::<Value>(value, item)?
        .into_iter()
        .map(|row| decode(field(row, item)?, item))
        .collect()
}

/// The MC screen carries its student aggregate in `screenData`. The deployed
/// NPAL action reads that aggregate to resolve the NPAL student; sending only
/// the active tab and filters makes it return an empty failure with no message.
fn student_aggregate(student: &StudentInfo) -> Value {
    json!({
        "List": {
            "List": [{
                "StudentInfo": {
                    "StudentId": &student.student_id,
                    "StudentName": &student.name,
                    "StudentNumber": &student.student_number,
                    "CourseName": &student.student_course,
                    "School": &student.student_school,
                }
            }]
        },
        "Count": "1",
        "DataFetchStatus": 1,
    })
}

fn list_variables(tab: McTab, filters: &McFilters, student: &StudentInfo) -> Value {
    let date = |s: &str| {
        if s.is_empty() {
            NULL_DATE.to_owned()
        } else {
            s.to_owned()
        }
    };
    json!({"ActiveTab":tab.wire(), "MC_Filters": {
        "StartDate":date(&filters.start_date), "EndDate":date(&filters.end_date), "MCStatus":filters.status,
    }, "GetStudentInfo": student_aggregate(student)})
}

fn parse_npal(data: Value, lists: &mut McLists) {
    let message = data
        .get("ErrorMsg")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let Some(response) = data.get("MCView_Response").cloned() else {
        // A failure may carry only the application-level message. Preserve it
        // instead of turning the whole list into a decode error.
        lists.npal_error = Some(message_or(message, "NPAL records could not be loaded."));
        return;
    };
    let Some(success) = response.get("IsSuccess").and_then(Value::as_bool) else {
        lists.npal_error = Some("NPAL records could not be loaded.".into());
        return;
    };
    if success && message.is_empty() {
        match list(response, "MCViewData") {
            Ok(rows) => lists.npal = rows,
            Err(error) => lists.npal_error = Some(error.to_string()),
        }
    } else {
        let message = if message.is_empty() {
            response
                .get("ErrorMessage")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        } else {
            message
        };
        lists.npal_error = Some(message_or(message, "NPAL records could not be loaded."));
    }
}

fn message_or(message: String, fallback: &str) -> String {
    if message.trim().is_empty() {
        fallback.into()
    } else {
        message
    }
}

/// A secondary list may fail without hiding the other source, except when the
/// session or deployment version changed; those need the app-wide recovery.
fn list_error(error: Error) -> Result<Option<String>> {
    match error {
        Error::NotLoggedIn | Error::ViewChanged { .. } => Err(error),
        _ => Ok(Some(error.to_string())),
    }
}

fn rejected(message: String, is_file_error: bool, fallback: &str) -> Error {
    Error::McRejected {
        message: message_or(message, fallback),
        is_file_error,
    }
}

/// MC errors pass only known-safe diagnostics through. Explicit business error
/// text is reserved for the current screen, never the shared event log.
fn private_mc_error(error: Error) -> Error {
    match error {
        Error::HttpStatus(401 | 403, _) | Error::NotLoggedIn => Error::NotLoggedIn,
        Error::Other(ref message) if message.starts_with(WEB_PAGE_RESPONSE) => Error::NotLoggedIn,
        Error::Server { ref message, .. }
            if message.contains("role required")
                || message.contains("No role validation found") =>
        {
            Error::NotLoggedIn
        }
        Error::RequestTimeout { .. }
        | Error::ViewChanged { .. }
        | Error::Unverified(_)
        | Error::MissingField(_)
        | Error::McRejected { .. } => error,
        Error::Http(_) | Error::HttpStatus(..) => {
            Error::Other("Could not contact NPGo. Check the connection and try again.".into())
        }
        _ => Error::Other("NPGo did not return usable medical certificate data.".into()),
    }
}

/// OutSystems `BinaryData` is base64 text on the wire; a byte array is accepted
/// for a shape seen in older captures. Unknown shapes fail closed.
fn attachment_bytes(value: Option<&Value>) -> Result<Vec<u8>> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(text)) => {
            let text = text.trim();
            if text.is_empty() {
                return Ok(Vec::new());
            }
            let payload = text.split_once(',').map(|(_, rest)| rest).unwrap_or(text);
            let compact: String = payload.chars().filter(|ch| !ch.is_whitespace()).collect();
            STANDARD
                .decode(&compact)
                .or_else(|_| URL_SAFE.decode(&compact))
                .map_err(|_| Error::Unverified("MC attachment is not decodable base64".into()))
        }
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_u64()
                    .and_then(|byte| u8::try_from(byte).ok())
                    .ok_or_else(|| {
                        Error::Unverified("MC attachment has a non-byte array element".into())
                    })
            })
            .collect(),
        Some(_) => Err(Error::Unverified(
            "MC attachment BinaryData has an unknown shape".into(),
        )),
    }
}

/// Strip any directory component and control characters before offering the
/// server's file name to the system save dialog.
fn download_name(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    let cleaned: String = base
        .chars()
        .map(|ch| {
            if ch.is_control() || ch == '/' || ch == '\\' {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_owned();
    if cleaned.is_empty() {
        "medical-certificate".to_owned()
    } else {
        cleaned
    }
}

fn download_mime(name: &str, file_type: &str) -> &'static str {
    let extension = Path::new(name)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or(file_type)
        .to_ascii_lowercase();
    match extension.as_str() {
        "pdf" => "application/pdf",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        _ => "application/octet-stream",
    }
}

fn decode_download(data: Value, name: &str, file_type: &str) -> Result<McDownload> {
    let error = data.get("Error");
    let has_error = error
        .and_then(|value| value.get("hasError").or_else(|| value.get("HasError")))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let message = error
        .and_then(|value| {
            value
                .get("ErrorMessage")
                .or_else(|| value.get("errorMessage"))
        })
        .and_then(Value::as_str)
        .unwrap_or_default();
    if has_error {
        return Err(Error::Other(message_or(
            message.to_owned(),
            "NPGo could not download the attachment.",
        )));
    }
    let bytes = attachment_bytes(data.get("BinaryData"))?;
    if bytes.is_empty() {
        return Err(Error::Other(message_or(
            message.to_owned(),
            "NPGo returned an empty attachment.",
        )));
    }
    if bytes.len() > MC_MAX_BYTES {
        return Err(Error::Other("The attachment is larger than 2 MB.".into()));
    }
    Ok(McDownload {
        name: download_name(name),
        mime: download_mime(name, file_type).to_owned(),
        bytes,
    })
}

impl ApiClient {
    /// Read the deployment token for this MC screen. No write is replayed on
    /// version changes; the next explicit screen reload fetches a fresh token.
    pub async fn mc_client(&self) -> Result<Self> {
        let data = self
            .fetch_latest_version()
            .await
            .map_err(private_mc_error)?;
        let version = Self::module_version_from_manifest(&data)
            .filter(|s| !s.is_empty())
            .ok_or(Error::MissingField("versionToken"))?;
        let mut c = self.clone();
        c.set_module_version(version);
        Ok(c)
    }

    async fn mc_data(&self, action: &str, variables: Value) -> Result<Value> {
        self.data_action(action, object(variables))
            .await
            .map_err(private_mc_error)
    }

    pub async fn mc_statuses(
        &self,
        tab: McTab,
        filters: &McFilters,
        student: &StudentInfo,
    ) -> Result<Vec<String>> {
        let data = self
            .mc_data(FILTERS, list_variables(tab, filters, student))
            .await?;
        let rows = decode_list::<Value>(field(data, "NPAL_Values")?, "NPAL_Values")?;
        rows.into_iter()
            .map(|row| {
                row.get("StatusDescription")
                    .or_else(|| row.get("InputValue"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or(Error::MissingField("StatusDescription"))
            })
            .collect()
    }

    pub async fn mc_list(&self, tab: McTab, filters: &McFilters) -> Result<McLists> {
        // The list screen owns the student aggregate; the deployed NPAL action
        // reads it to resolve the student instead of trusting only the session.
        let student = self.card_info().await.map_err(private_mc_error)?.student;
        if student.student_id.trim().is_empty() {
            return Err(Error::NotLoggedIn);
        }
        let variables = list_variables(tab, filters, &student);
        // The deployed list displays NPAL in Approval Status and NPGo in
        // Submission Status. Query each in its own tab, even when loading both.
        // The status dropdown is auxiliary: its failure must not hide records.
        let statuses = self
            .mc_statuses(tab, filters, &student)
            .await
            .unwrap_or_default();
        let mut lists = McLists {
            statuses,
            ..Default::default()
        };
        match self
            .mc_data(
                MC_LIST_NPGO,
                list_variables(McTab::Submission, filters, &student),
            )
            .await
        {
            Ok(data) => match list(data, "NPGo_MCLIst") {
                Ok(rows) => lists.npgo = rows,
                Err(error) => lists.npgo_error = Some(error.to_string()),
            },
            Err(error) => match list_error(error) {
                Ok(message) => lists.npgo_error = message,
                Err(error) => return Err(error),
            },
        }
        let npal_variables = if tab == McTab::Approval {
            variables
        } else {
            list_variables(McTab::Approval, filters, &student)
        };
        match self.mc_data(MC_LIST_NPAL, npal_variables).await {
            Ok(data) => parse_npal(data, &mut lists),
            Err(error) => match list_error(error) {
                Ok(message) => lists.npal_error = message,
                Err(error) => return Err(error),
            },
        }
        Ok(lists)
    }

    pub async fn mc_npgo_detail(&self, id: &str) -> Result<McDetail> {
        let student = self.card_info().await.map_err(private_mc_error)?.student;
        if student.student_id.trim().is_empty() {
            return Err(Error::NotLoggedIn);
        }
        let variables = json!({
            "NPGo_LeaveApplicationId": id,
            "MCViewDetails": "",
            "ActiveTab": McTab::Submission.wire(),
            "NPAL_MCView": McNpalRow::default(),
            "GetStudentInfo": student_aggregate(&student),
        });
        let data = self.mc_data(DETAIL, variables).await?;
        let attachments = nested_list(
            data.clone(),
            "LeaveApplicationAttachments",
            "LeaveApplicationAttachment",
        )?;
        // The detail output uses the same LeaveApplication + status record as
        // the list; the status label is not inside LeaveApplication itself.
        let row = decode(field(data, "LeaveApplication")?, "NPGo detail")?;
        Ok(McDetail::Npgo(row, attachments))
    }

    pub async fn mc_npal_detail(&self, mut row: McNpalRow) -> Result<McDetail> {
        // The legacy detail screen consumes the selected list record. Its
        // widget only loads the absence-reason dictionary, so ask for it only
        // when the list omitted the human-readable description. A failure here
        // leaves the record usable with its code instead of hiding the detail.
        if row.absent_reason_desc.is_empty() && !row.absent_reason_code.is_empty() {
            if let Ok(student) = self.card_info().await {
                let action = self.find(NPAL_REASONS)?;
                let variables = object(json!({
                    "MCView_Response": &row,
                    "StudentId": student.student.student_id,
                    "IsDownloading": false,
                }));
                validate_variables(action, &variables)?;
                if let Ok(data) = self
                    .call_in_view(action, DETAIL_VIEW, None, variables)
                    .await
                {
                    if let Ok(reasons) = list::<McOption>(data, "AbsenceReasonList") {
                        if let Some(reason) = reasons
                            .iter()
                            .find(|reason| reason.field_value == row.absent_reason_code)
                        {
                            row.absent_reason_desc.clone_from(&reason.description);
                        }
                    }
                }
            }
        }
        Ok(McDetail::Npal(row))
    }

    /// Download the selected NPAL attachment. The view widget builds its
    /// request record from the student id, transaction number and server
    /// filename; the student id comes from the same card-info call the detail
    /// path uses, so it is never invented locally.
    pub async fn mc_download_npal(&self, row: &McNpalRow) -> Result<McDownload> {
        if row.filename.trim().is_empty() {
            return Err(Error::Other("This certificate has no attachment.".into()));
        }
        let student = self.card_info().await.map_err(private_mc_error)?.student;
        if student.student_id.trim().is_empty() {
            return Err(Error::NotLoggedIn);
        }
        let data = self
            .server_action(
                NPAL_DOWNLOAD,
                json!({"Request": {
                    "StudentId": &student.student_id,
                    "TransactionNumber": &row.transaction_number,
                    "Filename": &row.filename,
                }}),
            )
            .await
            .map_err(private_mc_error)?;
        decode_download(data, &row.filename, "")
    }

    /// Download the NPGo leave application's local attachment. The server
    /// selects it by application id; `name` and `file_type` only label the
    /// saved file.
    pub async fn mc_download_npgo(
        &self,
        id: &str,
        name: &str,
        file_type: &str,
    ) -> Result<McDownload> {
        if id.trim().is_empty() {
            return Err(Error::MissingField("LeaveApplicationId"));
        }
        let data = self
            .server_action(NPGO_DOWNLOAD, json!({"LeaveApplicationId": id}))
            .await
            .map_err(private_mc_error)?;
        decode_download(data, name, file_type)
    }

    pub async fn mc_dropdowns(&self) -> Result<McDropdowns> {
        let variables = self.edit_variables_with_student().await?;
        let data = self.mc_data(DROPDOWNS, variables).await?;
        Ok(McDropdowns {
            reasons: nested_list(data.clone(), "AbsenceReason", "AbsenceReasonValues")?,
            absence_from: nested_list(data, "AbsenceFrom", "AbsenceFromValues")?,
        })
    }

    pub async fn mc_edit_feature(&self) -> Result<McFeatureToggle> {
        let variables = self.edit_variables_with_student().await?;
        decode(
            self.mc_data(EDIT_FLAG, variables).await?,
            "MC edit feature toggle",
        )
    }

    /// The edit screen sends the student aggregate too; the form's data
    /// actions can resolve the student from it just like the NPAL list.
    async fn edit_variables_with_student(&self) -> Result<Value> {
        let student = self.card_info().await.map_err(private_mc_error)?.student;
        if student.student_id.trim().is_empty() {
            return Err(Error::NotLoggedIn);
        }
        Ok(edit_variables(&student))
    }

    pub async fn mc_validate(
        &self,
        mut application: McApplication,
        file: &McFile,
        is_singapore: bool,
        feature: &McFeatureToggle,
    ) -> Result<ValidatedMc> {
        if !feature.partial_validation || feature.guid.is_empty() {
            return Err(rejected(
                String::new(),
                false,
                "MC file validation is not available for this session.",
            ));
        }
        let student = self.card_info().await.map_err(private_mc_error)?.student;
        if student.student_id.is_empty() || student.name.is_empty() {
            return Err(Error::NotLoggedIn);
        }
        application.student_id = student.student_id;
        application.student_name = student.name;
        let base64 = STANDARD.encode(&file.bytes);
        let size = file.bytes.len();
        let inputs = json!({
            "LeaveApplication": &application,
            "IsSingapore": is_singapore,
            "File": &base64,
            "Usersession": feature.guid,
        });
        let data = self
            .server_action_in_view(EDIT_VIEW, VALIDATE, inputs)
            .await
            .map_err(private_mc_error)?;
        let validation: Validation = decode(data, "MC validation")?;
        if !validation.is_success {
            return Err(rejected(
                validation.error_message,
                validation.is_file_error,
                "NPGo rejected the MC validation.",
            ));
        }
        if validation.guid.trim().is_empty()
            || validation.file_type.trim().is_empty()
            || validation.file_size != size
        {
            return Err(Error::Unverified(
                "MC validation did not return matching attachment metadata".into(),
            ));
        }
        Ok(ValidatedMc {
            application,
            file_name: file.name.clone(),
            base64,
            validation,
            is_singapore,
        })
    }

    pub async fn mc_create(&self, validated: ValidatedMc) -> Result<PendingMc> {
        let ValidatedMc {
            mut application,
            file_name,
            base64,
            validation,
            is_singapore,
        } = validated;
        let mut attachment = McAttachment {
            file_name,
            ..empty_attachment()
        };
        let inputs = json!({"LeaveApplication":&application, "LeaveApplicationAttachment":&attachment,
            "File":base64, "IsSingapore":is_singapore, "guid":validation.guid,
            "FileType":validation.file_type, "FileSize":validation.file_size});
        let data = self
            .server_action(CREATE, inputs)
            .await
            .map_err(private_mc_error)?;
        let created: Created = decode(data, "MC create")?;
        if !created.is_success {
            return Err(rejected(
                created.error_message,
                created.is_file_error,
                "NPGo could not create the MC.",
            ));
        }
        if created.leave_application_id.is_empty() {
            return Err(Error::MissingField("LeaveApplicationId"));
        }
        // The shipped summary client sends
        // `staticEntities.leaveApplicationStatus.processed`; the retained
        // request evidence records that value as 3.
        application.leave_application_status_id = 3;
        attachment.blob_name = validation.guid;
        attachment.file_type = validation.file_type;
        attachment.file_size = validation.file_size.to_string();
        Ok(PendingMc {
            id: created.leave_application_id,
            application,
            attachment,
        })
    }

    pub async fn mc_summary_feature(&self, pending: &PendingMc) -> Result<McFeatureToggle> {
        let student = self.card_info().await.map_err(private_mc_error)?.student;
        if student.student_id.trim().is_empty() {
            return Err(Error::NotLoggedIn);
        }
        let variables = json!({"LeaveApplicationId":&pending.id,
            "McLeaveApplicationId":&pending.id, "LeaveApplication2":pending.application,
            "LeaveApplicationAttachment":pending.attachment,
            "GetStudentInfo": student_aggregate(&student)});
        decode(
            self.mc_data(SUMMARY_FLAG, variables).await?,
            "MC summary feature toggle",
        )
    }

    pub async fn mc_scan_and_submit(&self, pending: &PendingMc) -> Result<McScanResult> {
        let data = self
            .with_request_budget(MC_SCAN_TIMEOUT)
            .server_action(
                SCAN,
                json!({"LeaveApplicationId":&pending.id,
            "LeaveApplication":pending.application, "LeaveApplicationAttachment":pending.attachment,
            "BlobName":pending.attachment.blob_name}),
            )
            .await
            .map_err(private_mc_error)?;
        decode(data, "MC scan and submit")
    }
}
