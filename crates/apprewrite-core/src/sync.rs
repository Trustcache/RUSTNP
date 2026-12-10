//! Offline sync units, refresh rule and the atomic refresh engine.
//!
//! Global auto-sync is disabled in the shipped app; screens trigger their unit
//! on load/pull-to-refresh. Each unit fetches its server actions first, maps
//! them to typed rows, then commits every table plus `SyncController` in one
//! transaction. Fields that are not statically known fail with `Unverified`.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::api::ApiClient;
use crate::error::{Error, Result};
use crate::model::{ClassInfo, ClassSemesterModule, ModuleListEntry, StudentInfo};
use crate::store::{Store, WriteOp};

/// eCard blob keys observed in `NPGo.controller.js:79-80,2699-2700`
/// (`StudentPhoto_Key` -> "StudentPhoto", `Barcode_key` -> "StudentBarcode").
pub const BINARY_KEY_PHOTO: &str = "StudentPhoto";
pub const BINARY_KEY_BARCODE: &str = "StudentBarcode";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncUnit {
    Home,
    ModuleList,
    Ecard,
    Timetable,
    All,
}

impl SyncUnit {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "home" => Some(Self::Home),
            "modulelist" | "module_list" => Some(Self::ModuleList),
            "ecard" => Some(Self::Ecard),
            "timetable" => Some(Self::Timetable),
            "all" | "" => Some(Self::All),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::ModuleList => "ModuleList",
            Self::Ecard => "Ecard",
            Self::Timetable => "Timetable",
            Self::All => "All",
        }
    }

    pub fn all() -> &'static [SyncUnit] {
        &[Self::Home, Self::ModuleList, Self::Ecard, Self::Timetable]
    }

    /// Server actions that must succeed before the unit is committed.
    pub fn server_actions(self) -> &'static [&'static str] {
        match self {
            Self::Home => &["screenservices/NPGo/ActionGetUserSchedule"],
            Self::ModuleList => &[
                "screenservices/NPGo/ActionSyncModuleList_PL",
                "screenservices/NPGo/ActionGetCurrentTermPeriod_PL",
            ],
            Self::Ecard => &["screenservices/NPGo/ActionGetCardInfo"],
            Self::Timetable => &[
                "screenservices/NPGo/ActionGetIPLClasses",
                "screenservices/NPGo/ActionSyncStudentTests",
                "screenservices/NPGo/ActionGetCurrentTermPeriod_PL",
                "screenservices/NPGo/ActionGetOALClasses",
            ],
            Self::All => &[],
        }
    }

    /// Tables replaced by the unit. `SYNCCONTROLLER` is updated in the same tx.
    pub fn tables(self) -> &'static [&'static str] {
        match self {
            Self::Home => &["OSUSR_8CS_STUDENTCALENDAR"],
            Self::ModuleList => &["OSUSR_8CS_MODULELIST", "OSUSR_8CS_TERMPERIOD"],
            Self::Ecard => &["OSUSR_8CS_STUDENTINFO", "OSUSR_8CS_USERBINARIES"],
            Self::Timetable => &[
                "OSUSR_8CS_STUDENTLOCALCLASSSEMESTER",
                "OSUSR_8CS_STUDENTEXAM",
                "OSUSR_8CS_STUDENTCT",
                "OSUSR_8CS_RESULTRELEASEBOOLEAN",
                "OSUSR_8CS_TERMPERIOD",
                "OSUSR_8CS_OALMODULES",
            ],
            Self::All => &[],
        }
    }
}

/// `DataSyncOn < SyncFinishOn && now > SyncFinishOn`.
pub fn should_refresh(
    data_sync_on: Option<&str>,
    finish: Option<&str>,
    now: DateTime<Utc>,
) -> bool {
    let (Some(data_sync_on), Some(finish)) = (data_sync_on, finish) else {
        return true;
    };
    let (Some(data_sync_on), Some(finish)) = (parse_time(data_sync_on), parse_time(finish)) else {
        return true;
    };
    data_sync_on < finish && now > finish
}

pub fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(value) {
        return Some(dt.with_timezone(&Utc));
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%d/%m/%Y %H:%M:%S",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(value, format) {
            return Some(dt.and_utc());
        }
    }
    None
}

// Typed server outputs -------------------------------------------------------
// These mirror the output names/types in api-catalogue.json, not guesses about
// undocumented fields. Unknown extra JSON is ignored by serde.

macro_rules! output {
    ($name:ident { $($field:ident : $ty:ty),* $(,)? }) => {
        #[derive(Debug, Clone, Default, Deserialize)]
        #[serde(rename_all = "PascalCase", default)]
        struct $name { $($field: $ty),* }
    };
}

output!(ModuleSyncOutput { modules: Vec<ModuleListEntry>, date_time: String });
output!(TermOutput {
    term_begin_date: String,
    term_end_date: String,
    freeze_date: String,
    grade_cap_date: String,
});
output!(CardOutput {
    student_info: StudentInfo,
    current_date_time: String
});
output!(ScheduleOutput { list: Vec<ClassInfo>, current_date_time: String });
output!(IplOutput { schedules: Vec<ClassSemesterModule>, current_date_time: String });
output!(OalOutput { list: Vec<ClassInfo>, current_date_time: String });
output!(TestsOutput {
    is_exam_released: bool,
    is_ct_released: bool,
    exam_list: Vec<ClassInfo>,
    ct_list: Vec<ClassInfo>,
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncReport {
    pub unit: &'static str,
    pub last_sync_on: String,
    pub written_rows: usize,
}

/// Runs the unit actions through `ApiClient` and commits their mapped rows.
pub struct SyncEngine<'a> {
    api: &'a ApiClient,
    store: &'a mut Store,
}

impl<'a> SyncEngine<'a> {
    pub fn new(api: &'a ApiClient, store: &'a mut Store) -> Self {
        Self { api, store }
    }

    pub async fn sync_all(&mut self) -> Result<Vec<SyncReport>> {
        let mut reports = Vec::with_capacity(4);
        for unit in SyncUnit::all() {
            reports.push(self.sync_unit(*unit).await?);
        }
        Ok(reports)
    }

    pub async fn sync_unit(&mut self, unit: SyncUnit) -> Result<SyncReport> {
        match unit {
            SyncUnit::Home => {
                let output = self
                    .fetch::<ScheduleOutput>("screenservices/NPGo/ActionGetUserSchedule")
                    .await?;
                let rows = class_rows(&output.list);
                self.commit(
                    unit,
                    output.current_date_time,
                    vec![WriteOp::Replace {
                        table: "OSUSR_8CS_STUDENTCALENDAR",
                        rows: &rows,
                    }],
                )
                .await
            }
            SyncUnit::ModuleList => {
                let output = self
                    .fetch::<ModuleSyncOutput>("screenservices/NPGo/ActionSyncModuleList_PL")
                    .await?;
                let term = self.fetch_term().await?;
                let module_rows = module_rows(&output.modules);
                let term_rows = term_rows(&term);
                self.commit(
                    unit,
                    output.date_time,
                    vec![
                        WriteOp::Replace {
                            table: "OSUSR_8CS_MODULELIST",
                            rows: &module_rows,
                        },
                        WriteOp::Replace {
                            table: "OSUSR_8CS_TERMPERIOD",
                            rows: &term_rows,
                        },
                    ],
                )
                .await
            }
            SyncUnit::Ecard => {
                let output = self
                    .fetch::<CardOutput>("screenservices/NPGo/ActionGetCardInfo")
                    .await?;
                let student_rows = student_rows(&output.student_info);
                let photo =
                    decode_binary(output.student_info.student_photo.as_ref(), BINARY_KEY_PHOTO)?;
                let barcode = decode_binary(
                    output.student_info.student_barcode.as_ref(),
                    BINARY_KEY_BARCODE,
                )?;
                let sync_on = now_utc();
                self.commit(
                    unit,
                    output.current_date_time,
                    vec![
                        WriteOp::Replace {
                            table: "OSUSR_8CS_STUDENTINFO",
                            rows: &student_rows,
                        },
                        WriteOp::Binary {
                            key: BINARY_KEY_PHOTO,
                            bytes: &photo,
                            sync_on: Some(&sync_on),
                        },
                        WriteOp::Binary {
                            key: BINARY_KEY_BARCODE,
                            bytes: &barcode,
                            sync_on: Some(&sync_on),
                        },
                    ],
                )
                .await
            }
            SyncUnit::Timetable => {
                let ipl = self
                    .fetch::<IplOutput>("screenservices/NPGo/ActionGetIPLClasses")
                    .await?;
                let tests = self
                    .fetch::<TestsOutput>("screenservices/NPGo/ActionSyncStudentTests")
                    .await?;
                let term = self.fetch_term().await?;
                let oal = self
                    .fetch::<OalOutput>("screenservices/NPGo/ActionGetOALClasses")
                    .await?;
                let ipl_rows = ipl_rows(&ipl.schedules);
                let exam_rows = class_rows(&tests.exam_list);
                let ct_rows = class_rows(&tests.ct_list);
                let release_rows = release_rows(&tests);
                let term_rows = term_rows(&term);
                let oal_rows = class_rows(&oal.list);
                self.commit(
                    unit,
                    ipl.current_date_time,
                    vec![
                        WriteOp::Replace {
                            table: "OSUSR_8CS_STUDENTLOCALCLASSSEMESTER",
                            rows: &ipl_rows,
                        },
                        WriteOp::Replace {
                            table: "OSUSR_8CS_STUDENTEXAM",
                            rows: &exam_rows,
                        },
                        WriteOp::Replace {
                            table: "OSUSR_8CS_STUDENTCT",
                            rows: &ct_rows,
                        },
                        WriteOp::Replace {
                            table: "OSUSR_8CS_RESULTRELEASEBOOLEAN",
                            rows: &release_rows,
                        },
                        WriteOp::Replace {
                            table: "OSUSR_8CS_TERMPERIOD",
                            rows: &term_rows,
                        },
                        WriteOp::Replace {
                            table: "OSUSR_8CS_OALMODULES",
                            rows: &oal_rows,
                        },
                    ],
                )
                .await
            }
            SyncUnit::All => Err(Error::Unverified(
                "SyncUnit::All has no single server snapshot; use sync_all()".into(),
            )),
        }
    }

    async fn fetch<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let data = self.api.server_action(path, json!({})).await?;
        if data.is_null() {
            return Err(Error::Unverified(format!(
                "{path} returned no data object; response shape is not statically verified"
            )));
        }
        serde_json::from_value(data).map_err(Error::Json)
    }

    async fn fetch_term(&self) -> Result<TermOutput> {
        self.fetch("screenservices/NPGo/ActionGetCurrentTermPeriod_PL")
            .await
    }

    async fn commit(
        &mut self,
        unit: SyncUnit,
        last_sync_on: String,
        ops: Vec<WriteOp<'_>>,
    ) -> Result<SyncReport> {
        let at = required_time(&last_sync_on)?;
        let written = self.store.commit_ops(&ops, Some((unit.as_str(), &at)))?;
        Ok(SyncReport {
            unit: unit.as_str(),
            last_sync_on: at,
            written_rows: written,
        })
    }
}

fn required_time(value: &str) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.starts_with("0001-01-01") {
        return Err(Error::Unverified(
            "server action returned no usable CurrentDateTime for SyncController".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

fn now_utc() -> String {
    Utc::now().to_rfc3339()
}

fn date_only(value: &str) -> String {
    value.split(['T', ' ']).next().unwrap_or(value).to_owned()
}

fn to_row<T: serde::Serialize>(value: &T) -> Map<String, Value> {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn class_rows(list: &[ClassInfo]) -> Vec<Map<String, Value>> {
    list.iter().map(to_row).collect()
}

fn module_rows(list: &[ModuleListEntry]) -> Vec<Map<String, Value>> {
    list.iter().map(to_row).collect()
}

fn ipl_rows(list: &[ClassSemesterModule]) -> Vec<Map<String, Value>> {
    list.iter()
        .map(|item| {
            let mut row = to_row(&item.class_semester);
            row.insert("ModuleId".into(), json!(item.module_id));
            row
        })
        .collect()
}

/// `StudentInfoRec` -> local `OSUSR_8CS_STUDENTINFO` (field names differ).
fn student_rows(info: &StudentInfo) -> Vec<Map<String, Value>> {
    vec![
        [
            ("StudentId".to_owned(), json!(info.student_id)),
            ("StudentName".to_owned(), json!(info.name)),
            ("StudentNumber".to_owned(), json!(info.student_number)),
            ("CourseName".to_owned(), json!(info.student_course)),
            ("School".to_owned(), json!(info.student_school)),
        ]
        .into_iter()
        .collect(),
    ]
}

/// OutSystems sets the integer PK to `NullIdentifier()` (0) on sync.
fn term_rows(term: &TermOutput) -> Vec<Map<String, Value>> {
    vec![
        [
            ("Id".to_owned(), json!(0)),
            (
                "TermStartDate".to_owned(),
                json!(date_only(&term.term_begin_date)),
            ),
            (
                "TermEndDate".to_owned(),
                json!(date_only(&term.term_end_date)),
            ),
            ("FreezeDate".to_owned(), json!(date_only(&term.freeze_date))),
            (
                "GradeCapDate".to_owned(),
                json!(date_only(&term.grade_cap_date)),
            ),
        ]
        .into_iter()
        .collect(),
    ]
}

fn release_rows(tests: &TestsOutput) -> Vec<Map<String, Value>> {
    vec![
        [
            ("Id".to_owned(), json!(0)),
            (
                "IsExamScheduleRelease".to_owned(),
                json!(tests.is_exam_released),
            ),
            (
                "IsCTScheduleRelease".to_owned(),
                json!(tests.is_ct_released),
            ),
        ]
        .into_iter()
        .collect(),
    ]
}

/// OutSystems `BinaryData` is base64 text on the wire. Byte arrays are accepted
/// for the manual session-import path; unknown shapes fail closed.
fn decode_binary(value: Option<&Value>, field: &'static str) -> Result<Vec<u8>> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(text)) => {
            let text = text.trim();
            if text.is_empty() {
                return Ok(Vec::new());
            }
            let payload = text.split_once(',').map(|(_, rest)| rest).unwrap_or(text);
            STANDARD
                .decode(payload)
                .or_else(|_| URL_SAFE.decode(payload))
                .map_err(|e| {
                    Error::Unverified(format!("{field} is not decodable BinaryData base64: {e}"))
                })
        }
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_u64()
                    .and_then(|n| u8::try_from(n).ok())
                    .ok_or_else(|| {
                        Error::Unverified(format!("{field} has a non-byte array element"))
                    })
            })
            .collect(),
        Some(Value::Object(_)) => Err(Error::Unverified(format!(
            "{field} uses an object BinaryData shape not observed in the bundle"
        ))),
        Some(_) => Err(Error::Unverified(format!(
            "{field} has an unobserved BinaryData shape"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_units() {
        assert_eq!(SyncUnit::parse("home"), Some(SyncUnit::Home));
        assert_eq!(SyncUnit::parse("ModuleList"), Some(SyncUnit::ModuleList));
        assert_eq!(SyncUnit::parse("bogus"), None);
        assert_eq!(SyncUnit::all().len(), 4);
    }

    #[test]
    fn refresh_rule_matches_observation() {
        let now = parse_time("2026-02-01T00:00:00Z").unwrap();
        assert!(should_refresh(
            Some("2026-01-01T00:00:00Z"),
            Some("2026-01-15T00:00:00Z"),
            now
        ));
        assert!(!should_refresh(
            Some("2026-01-20T00:00:00Z"),
            Some("2026-01-15T00:00:00Z"),
            now
        ));
        assert!(!should_refresh(
            Some("2026-01-01T00:00:00Z"),
            Some("2026-03-15T00:00:00Z"),
            now
        ));
        assert!(should_refresh(None, None, now));
    }

    #[test]
    fn typed_outputs_map_to_local_columns() {
        let term: TermOutput = serde_json::from_value(json!({
            "TermBeginDate": "2026-01-01T00:00:00",
            "TermEndDate": "2026-05-31T00:00:00",
            "FreezeDate": "2026-01-15",
            "GradeCapDate": "2026-02-15"
        }))
        .unwrap();
        let row = &term_rows(&term)[0];
        assert_eq!(row["Id"], json!(0));
        assert_eq!(row["TermStartDate"], json!("2026-01-01"));
        let schedule: ScheduleOutput = serde_json::from_value(json!({
            "List": [{"PrimaryKey": "p1", "Subject": "Math"}],
            "CurrentDateTime": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(schedule.list[0].primary_key, "p1");
        assert_eq!(class_rows(&schedule.list)[0]["PrimaryKey"], json!("p1"));
    }

    #[test]
    fn ecard_binary_keys_match_the_shipped_controller() {
        assert_eq!(BINARY_KEY_PHOTO, "StudentPhoto");
        assert_eq!(BINARY_KEY_BARCODE, "StudentBarcode");
        assert_eq!(
            SyncUnit::Ecard.tables(),
            &["OSUSR_8CS_STUDENTINFO", "OSUSR_8CS_USERBINARIES"]
        );
    }

    #[test]
    fn binary_decoding_fails_closed() {
        assert_eq!(
            decode_binary(Some(&json!("aGk=")), "StudentPhoto").unwrap(),
            b"hi"
        );
        assert_eq!(
            decode_binary(None, "StudentPhoto").unwrap(),
            Vec::<u8>::new()
        );
        assert!(matches!(
            decode_binary(Some(&json!({"x": 1})), "StudentPhoto"),
            Err(Error::Unverified(_))
        ));
    }

    #[test]
    fn all_unit_has_no_snapshot() {
        assert!(SyncUnit::All.tables().is_empty());
        assert!(SyncUnit::All.server_actions().is_empty());
        assert_eq!(SyncUnit::Home.tables(), &["OSUSR_8CS_STUDENTCALENDAR"]);
    }
}
