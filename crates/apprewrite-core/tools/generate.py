#!/usr/bin/env python3
"""Regenerate src/catalogue.rs and src/schema.rs from App-Rewrite/api-catalogue.json.

The catalogue itself is a static RE artefact (work/reports/api-catalogue.json);
this script never contacts a server. Run from anywhere:

    python3 crates/apprewrite-core/tools/generate.py

Build.rs re-validates the committed output on every build.
"""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
CRATE = TOOLS.parent
ROOT = CRATE.parents[1]
CATALOGUE = ROOT / "api-catalogue.json"
if not CATALOGUE.exists():
    CATALOGUE = ROOT.parent / "work" / "reports" / "api-catalogue.json"

EXPECTED_ACTIONS = 94
EXPECTED_TABLES = 13
SQL_TYPES = {
    "TEXT": "TEXT",
    "DATE": "TEXT",
    "DATE_TIME": "TEXT",
    "BOOLEAN": "INTEGER",
    "INTEGER": "INTEGER",
    "LONGINTEGER": "INTEGER",
    "DECIMAL": "REAL",
    "BINARY_DATA": "BLOB",
}


def rust_string(value: str) -> str:
    return '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"'


def rust_option_string(value: str | None) -> str:
    return "None" if value is None else f"Some({rust_string(value)})"


def rust_list(values: list[str]) -> str:
    return "&[" + ", ".join(rust_string(v) for v in values) + "]"


def generate_catalogue(data: dict) -> str:
    actions = data["actions"]
    lines = [
        "// @generated from api-catalogue.json by crates/apprewrite-core/tools/generate.py. DO NOT EDIT.",
        "// Static RE evidence only; no live server data. Run the generator after changing the catalogue.",
        "#![allow(clippy::all)]",
        "",
        "/// Number of endpoints in the shipped NPGo 1.02 catalogue (machine-readable assertion).",
        f"pub const EXPECTED_ACTION_COUNT: usize = {EXPECTED_ACTIONS};",
        f"pub const ACTION_COUNT: usize = ACTIONS.len();",
        f"pub const EXPECTED_TABLE_COUNT: usize = {EXPECTED_TABLES};",
        "",
        "#[derive(Debug, Clone, Copy, PartialEq, Eq)]",
        "pub enum ActionKind { ServerAction, DataAction }",
        "",
        "#[derive(Debug, Clone, Copy)]",
        "pub struct ActionDef {",
        "    pub id: &'static str,",
        "    pub kind: ActionKind,",
        "    pub path: &'static str,",
        "    pub api_version: &'static str,",
        "    pub view_name: &'static str,",
        "    pub screen: Option<&'static str>,",
        "    pub inputs: &'static [&'static str],",
        "    pub screen_inputs: &'static [&'static str],",
        "    pub screen_variables: &'static [&'static str],",
        "}",
        "",
        f"pub const BASE_PATH: &str = {rust_string(data['baseUrl'].replace('https://osapps.np.edu.sg', ''))};",
        f"pub const MODULE_VERSION_TOKEN: &str = {rust_string(data['moduleVersionToken'])};",
        f"pub const ANONYMOUS_CSRF: &str = {rust_string(data['auth']['csrf']['anonymousToken'])};",
        f"pub const SESSION_COOKIE: &str = {rust_string(data['auth']['sessionCookie'])};",
        "",
        "pub const ACTIONS: &[ActionDef] = &[",
    ]
    for action in actions:
        kind = "ServerAction" if action["kind"] == "server_action" else "DataAction"
        lines.append(
            "    ActionDef { "
            f"id: {rust_string(action['id'])}, "
            f"kind: ActionKind::{kind}, "
            f"path: {rust_string(action['path'])}, "
            f"api_version: {rust_string(action['apiVersion'])}, "
            f"view_name: {rust_string(action['viewName'])}, "
            f"screen: {rust_option_string(action.get('screen'))}, "
            f"inputs: {rust_list([i['name'] for i in action['inputs']])}, "
            f"screen_inputs: {rust_list([i['name'] if isinstance(i, dict) else i for i in action['screenInputs']])}, "
            f"screen_variables: {rust_list([i['name'] if isinstance(i, dict) else i for i in action['screenVariables']])}, "
            "},"
        )
    lines += [
        "];",
        "",
        "pub fn find(action: &str) -> Option<&'static ActionDef> {",
        "    ACTIONS.iter().find(|a| a.id == action || a.path == action)",
        "}",
        "",
        "/// Suffix lookup is convenient for the handful of actions whose id is an",
        "/// OutSystems aggregate GUID rather than a path. Exact ids win.",
        "pub fn find_by_suffix(suffix: &str) -> Option<&'static ActionDef> {",
        "    find(suffix).or_else(|| ACTIONS.iter().find(|a| a.id.ends_with(suffix) || a.path.ends_with(suffix)))",
        "}",
        "",
    ]
    return "\n".join(lines)


def generate_schema(data: dict) -> str:
    lines = [
        "// @generated from api-catalogue.json by crates/apprewrite-core/tools/generate.py. DO NOT EDIT.",
        "// All 13 OSUSR_8CS_* client entities of NPGo 1.02. Dates are stored as UTC text.",
        f"pub const EXPECTED_TABLE_COUNT: usize = {EXPECTED_TABLES};",
        f"pub const TABLE_COUNT: usize = SCHEMA.len();",
        "",
        "pub const SCHEMA: &[(&str, &str)] = &[",
    ]
    for table in data["localTables"]:
        columns = []
        for column in table["columns"]:
            sql_type = SQL_TYPES[column["type"]]
            pk = " PRIMARY KEY NOT NULL" if column["primaryKey"] else ""
            columns.append(f'"{column["name"]}" {sql_type}{pk}')
        ddl = f'CREATE TABLE IF NOT EXISTS "{table["table"]}" (' + ", ".join(columns) + ")"
        lines.append(f"    ({rust_string(table['table'])}, r#\"{ddl}\"#),")
    lines += ["];", ""]
    return "\n".join(lines)


def validate(data: dict) -> None:
    actions = data["actions"]
    tables = data["localTables"]
    assert len(actions) == EXPECTED_ACTIONS, f"expected {EXPECTED_ACTIONS} actions, got {len(actions)}"
    assert len(tables) == EXPECTED_TABLES, f"expected {EXPECTED_TABLES} tables, got {len(tables)}"
    paths = [a["path"] for a in actions]
    assert len(set(paths)) == len(paths), "duplicate action paths"
    assert all(a["apiVersion"] and a["viewName"] for a in actions), "empty action token/view"
    assert all(t["table"].startswith("OSUSR_8CS_") for t in tables), "unexpected table prefix"
    for t in tables:
        assert all(c["type"] in SQL_TYPES for c in t["columns"]), f"unmapped SQL type in {t['table']}"


def main() -> int:
    with CATALOGUE.open(encoding="utf-8") as handle:
        data = json.load(handle)
    validate(data)
    catalogue_path = CRATE / "src" / "catalogue.rs"
    schema_path = CRATE / "src" / "schema.rs"
    catalogue_path.write_text(generate_catalogue(data), encoding="utf-8")
    schema_path.write_text(generate_schema(data), encoding="utf-8")
    # Keep output byte-identical to cargo fmt so regeneration never dirties the tree; rustfmt is optional.
    rustfmt = shutil.which("rustfmt")
    if rustfmt:
        for path in (catalogue_path, schema_path):
            subprocess.run([rustfmt, "--edition", "2024", str(path)], check=True)
    print(f"generated {len(data['actions'])} actions, {len(data['localTables'])} tables")
    return 0


if __name__ == "__main__":
    sys.exit(main())
