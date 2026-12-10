// @generated from api-catalogue.json by crates/apprewrite-core/tools/generate.py. DO NOT EDIT.
// All 13 OSUSR_8CS_* client entities of NPGo 1.02. Dates are stored as UTC text.
pub const EXPECTED_TABLE_COUNT: usize = 13;
pub const TABLE_COUNT: usize = SCHEMA.len();

pub const SCHEMA: &[(&str, &str)] = &[
    (
        "OSUSR_8CS_SYNCCONTROLLER",
        r#"CREATE TABLE IF NOT EXISTS "OSUSR_8CS_SYNCCONTROLLER" ("SyncUnit" TEXT PRIMARY KEY NOT NULL, "LastSyncOn" TEXT)"#,
    ),
    (
        "OSUSR_8CS_STUDENTLOCALCLASSSEMESTER",
        r#"CREATE TABLE IF NOT EXISTS "OSUSR_8CS_STUDENTLOCALCLASSSEMESTER" ("PrimaryKey" TEXT PRIMARY KEY NOT NULL, "Description" TEXT, "Subject" TEXT, "Facility" TEXT, "StartDateTime" TEXT, "EndDateTime" TEXT, "IsMon" INTEGER, "IsTue" INTEGER, "IsWed" INTEGER, "IsThurs" INTEGER, "IsFri" INTEGER, "IsSat" INTEGER, "IsSun" INTEGER, "OddEvenIndicator" TEXT, "IsActive" INTEGER, "ModuleId" TEXT, "StudentInfoId" TEXT)"#,
    ),
    (
        "OSUSR_8CS_MCLEAVEAPPLICATION",
        r#"CREATE TABLE IF NOT EXISTS "OSUSR_8CS_MCLEAVEAPPLICATION" ("Id" INTEGER PRIMARY KEY NOT NULL, "StudentId" TEXT, "StudentName" TEXT, "AbsenceReasonCode" TEXT, "AbsenceReasonDescription" TEXT, "AbsenceReasonIsMC" INTEGER, "StartDate" TEXT, "EndDate" TEXT, "Duration" INTEGER, "MCNumber" TEXT, "ClinicTelNumber" TEXT, "DateOfIssued" TEXT, "ClinicName_Remarks" TEXT, "AbsenceFromCode" TEXT, "AbsenceFromDescription" TEXT, "LeaveApplicationStatusId" INTEGER, "ApprovalRejectionRemarks" TEXT, "SumissionDateTime" TEXT, "FileType" TEXT, "FileSize" INTEGER, "FileName" TEXT, "BinaryData" BLOB, "BlobName" TEXT)"#,
    ),
    (
        "OSUSR_8CS_STUDENTEXAM",
        r#"CREATE TABLE IF NOT EXISTS "OSUSR_8CS_STUDENTEXAM" ("PrimaryKey" TEXT PRIMARY KEY NOT NULL, "Subject" TEXT, "Location" TEXT, "StartTime" TEXT, "EndTime" TEXT, "ClassTypeId" INTEGER, "ClassTypeLabel" TEXT, "SeatNo" TEXT)"#,
    ),
    (
        "OSUSR_8CS_OALMODULES",
        r#"CREATE TABLE IF NOT EXISTS "OSUSR_8CS_OALMODULES" ("PrimaryKey" TEXT PRIMARY KEY NOT NULL, "Subject" TEXT, "Location" TEXT, "StartTime" TEXT, "EndTime" TEXT, "ClassTypeId" INTEGER, "ClassTypeLabel" TEXT, "SeatNo" TEXT)"#,
    ),
    (
        "OSUSR_8CS_USERBINARIES",
        r#"CREATE TABLE IF NOT EXISTS "OSUSR_8CS_USERBINARIES" ("Key" TEXT PRIMARY KEY NOT NULL, "BinaryData" BLOB, "SyncOn" TEXT)"#,
    ),
    (
        "OSUSR_8CS_MODULELIST",
        r#"CREATE TABLE IF NOT EXISTS "OSUSR_8CS_MODULELIST" ("ModulePrimaryKey" TEXT PRIMARY KEY NOT NULL, "Description" TEXT, "HasIPL" INTEGER, "HasOAL" INTEGER, "IsExaminable" INTEGER, "IsPLP" INTEGER, "AttendanceRate" REAL, "IsExclAttendance" INTEGER, "GradeCapAttendanceRate" REAL)"#,
    ),
    (
        "OSUSR_8CS_STUDENTCT",
        r#"CREATE TABLE IF NOT EXISTS "OSUSR_8CS_STUDENTCT" ("PrimaryKey" TEXT PRIMARY KEY NOT NULL, "Subject" TEXT, "Location" TEXT, "StartTime" TEXT, "EndTime" TEXT, "ClassTypeId" INTEGER, "ClassTypeLabel" TEXT, "SeatNo" TEXT)"#,
    ),
    (
        "OSUSR_8CS_RESULTRELEASEBOOLEAN",
        r#"CREATE TABLE IF NOT EXISTS "OSUSR_8CS_RESULTRELEASEBOOLEAN" ("Id" INTEGER PRIMARY KEY NOT NULL, "IsExamScheduleRelease" INTEGER, "IsCTScheduleRelease" INTEGER)"#,
    ),
    (
        "OSUSR_8CS_STUDENTCALENDAR",
        r#"CREATE TABLE IF NOT EXISTS "OSUSR_8CS_STUDENTCALENDAR" ("PrimaryKey" TEXT PRIMARY KEY NOT NULL, "Subject" TEXT, "Location" TEXT, "StartTime" TEXT, "EndTime" TEXT, "ClassTypeId" INTEGER, "ClassTypeLabel" TEXT, "SeatNo" TEXT)"#,
    ),
    (
        "OSUSR_8CS_USERSETTINGS",
        r#"CREATE TABLE IF NOT EXISTS "OSUSR_8CS_USERSETTINGS" ("Key" TEXT PRIMARY KEY NOT NULL, "Value" TEXT, "SyncOn" TEXT)"#,
    ),
    (
        "OSUSR_8CS_STUDENTINFO",
        r#"CREATE TABLE IF NOT EXISTS "OSUSR_8CS_STUDENTINFO" ("StudentId" TEXT PRIMARY KEY NOT NULL, "StudentName" TEXT, "StudentNumber" TEXT, "CourseName" TEXT, "School" TEXT)"#,
    ),
    (
        "OSUSR_8CS_TERMPERIOD",
        r#"CREATE TABLE IF NOT EXISTS "OSUSR_8CS_TERMPERIOD" ("Id" INTEGER PRIMARY KEY NOT NULL, "TermStartDate" TEXT, "TermEndDate" TEXT, "FreezeDate" TEXT, "GradeCapDate" TEXT)"#,
    ),
];
