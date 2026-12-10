//! MC list, private details, attachment download and two-step submission.
use apprewrite_api::Screen;
use apprewrite_service::{
    mc::{McApplication, McDetail, McOption, McTab},
    state::AppState,
};
use apprewrite_theme as theme;
use egui::{Align, Color32, Layout, RichText, Ui, Vec2};

use crate::widgets::{self, HeaderAction};

pub fn list(ui: &mut Ui, state: &mut AppState) -> Option<Screen> {
    if widgets::header(
        ui,
        "Medical certificates",
        "View or submit a medical certificate",
        true,
        false,
    ) == HeaderAction::Back
    {
        state.back();
        return None;
    }
    super::banner(ui, state);
    widgets::error_banner(ui, state.last_error());
    if !state.is_live() {
        widgets::notice(ui, "Sign in to view or submit medical certificates.");
        return None;
    }
    if state.mc().submitted {
        widgets::notice(ui, "Medical certificate submitted.");
    }
    if apprewrite_theme::cta(ui, "Submit a medical certificate", true) {
        return Some(Screen::McSubmit);
    }
    if state.mc().lists.is_none() && !state.mc().loading() && state.mc().error.is_none() {
        state.load_mc_list();
    }
    let current_tab = state.mc().tab;
    let mut tab = current_tab;
    ui.add_enabled_ui(!state.mc().loading(), |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut tab, McTab::Approval, "Approval status");
            ui.selectable_value(&mut tab, McTab::Submission, "Submission status");
        });
    });
    if tab != current_tab {
        state.mc_mut().tab = tab;
        state.mc_mut().filters.status.clear();
        state.load_mc_list();
    }
    let mc = state.mc_mut();
    let apply = ui
        .add_enabled_ui(!mc.loading(), |ui| {
            ui.collapsing("Filters", |ui| {
                text(ui, "From (YYYY-MM-DD)", &mut mc.filters.start_date);
                text(ui, "To (YYYY-MM-DD)", &mut mc.filters.end_date);
                if let Some(lists) = &mc.lists {
                    egui::ComboBox::from_id_salt("mc_status")
                        .selected_text(if mc.filters.status.is_empty() {
                            "All statuses"
                        } else {
                            &mc.filters.status
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut mc.filters.status,
                                String::new(),
                                "All statuses",
                            );
                            for status in &lists.statuses {
                                if !status.is_empty() {
                                    ui.selectable_value(
                                        &mut mc.filters.status,
                                        status.clone(),
                                        status,
                                    );
                                }
                            }
                        });
                }
            });
            ui.button("Apply filters / refresh").clicked()
        })
        .inner;
    if apply {
        state.load_mc_list();
    }
    feedback(ui, state);
    if state.mc().error.is_some() && !state.mc().loading() && ui.button("Retry").clicked() {
        state.load_mc_list();
    }
    let mut selected = None;
    if let Some(lists) = &state.mc().lists {
        match tab {
            McTab::Approval => {
                if let Some(error) = &lists.npal_error {
                    widgets::notice(ui, error);
                } else if lists.npal.is_empty() {
                    widgets::empty(ui, "No medical certificates match these filters.");
                }
                for (index, row) in lists.npal.iter().enumerate() {
                    let (submitted, time) = (
                        pretty_date(&row.submission_date),
                        row.submission_time.trim().to_owned(),
                    );
                    if mc_card(
                        ui,
                        row.mc_number.trim(),
                        reason_title(&row.absent_reason_desc),
                        &date_range(&row.mc_start_date, &row.mc_end_date),
                        &submitted,
                        &time,
                        row.approval_status.trim(),
                    ) {
                        selected = Some(index);
                    }
                    ui.add_space(10.0);
                }
            }
            McTab::Submission => {
                if let Some(error) = &lists.npgo_error {
                    widgets::notice(ui, error);
                } else if lists.npgo.is_empty() {
                    widgets::empty(ui, "No medical certificates match these filters.");
                }
                for (index, row) in lists.npgo.iter().enumerate() {
                    let application = &row.leave_application;
                    let (submitted, time) = split_datetime(&application.submission_date_time);
                    if mc_card(
                        ui,
                        application.mc_number.trim(),
                        reason_title(&application.absence_reason_description),
                        &date_range(&application.start_date, &application.end_date),
                        &submitted,
                        &time,
                        row.leave_application_status.label.trim(),
                    ) {
                        selected = Some(index);
                    }
                    ui.add_space(10.0);
                }
            }
        }
    }
    if let Some(index) = selected {
        state.open_mc_detail(index);
    }
    None
}

/// One list card: certificate number, reason and dates on the left; status and
/// submission timestamp on the right. Mirrors the live NPGo MC list.
fn mc_card(
    ui: &mut Ui,
    number: &str,
    title: &str,
    range: &str,
    submitted: &str,
    time: &str,
    status: &str,
) -> bool {
    widgets::clickable_card(ui, |ui| {
        let width = ui.available_width().max(1.0);
        let right = 112.0_f32.min(width * 0.45);
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new((width - right).max(1.0), 0.0),
                Layout::top_down(Align::Min),
                |ui| {
                    if !number.is_empty() {
                        ui.label(
                            RichText::new(number)
                                .font(theme::font_semi(11.0))
                                .color(theme::muted()),
                        );
                    }
                    ui.add(
                        egui::Label::new(
                            RichText::new(title)
                                .font(theme::font_bold(15.5))
                                .color(theme::text_strong()),
                        )
                        .wrap(),
                    );
                    if !range.is_empty() {
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(range)
                                .font(theme::font_body(12.0))
                                .color(theme::muted()),
                        );
                    }
                },
            );
            ui.with_layout(Layout::top_down(Align::Max), |ui| {
                if !status.is_empty() {
                    let (fill, foreground) = status_tone(status);
                    widgets::pill(ui, status, fill, foreground);
                    ui.add_space(4.0);
                }
                if !submitted.is_empty() {
                    ui.label(
                        RichText::new(submitted)
                            .font(theme::font_body(11.5))
                            .color(theme::muted()),
                    );
                }
                if !time.is_empty() {
                    ui.label(
                        RichText::new(time)
                            .font(theme::font_body(11.5))
                            .color(theme::muted()),
                    );
                }
            });
        });
    })
}

fn status_tone(status: &str) -> (Color32, Color32) {
    let status = status.to_ascii_lowercase();
    let tone =
        if status.contains("approv") || status.contains("present") || status.contains("success") {
            theme::success()
        } else if status.contains("reject") || status.contains("absent") || status.contains("fail")
        {
            theme::danger()
        } else if status.contains("pending")
            || status.contains("submit")
            || status.contains("process")
            || status.contains("await")
        {
            theme::warning()
        } else {
            theme::muted()
        };
    (tone.gamma_multiply(0.16), tone)
}

fn reason_title(value: &str) -> &str {
    let value = value.trim();
    if value.is_empty() {
        "Medical certificate"
    } else {
        value
    }
}

fn pretty_date(value: &str) -> String {
    let value = value.trim();
    if value.is_empty() || value.starts_with("1900-01-01") {
        return String::new();
    }
    chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map(|date| date.format("%d %b %Y").to_string())
        .unwrap_or_else(|_| value.to_owned())
}

fn date_range(start: &str, end: &str) -> String {
    let start = pretty_date(start);
    let end = pretty_date(end);
    match (start.is_empty(), end.is_empty()) {
        (true, true) => String::new(),
        (false, true) => start,
        (true, false) => end,
        (false, false) if start == end => start,
        (false, false) => format!("{start} - {end}"),
    }
}

fn split_datetime(value: &str) -> (String, String) {
    let value = value.trim();
    if value.is_empty() || value.starts_with("1900-01-01") {
        return (String::new(), String::new());
    }
    match chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S") {
        Ok(at) => (
            at.format("%d %b %Y").to_string(),
            at.format("%I:%M %p").to_string(),
        ),
        Err(_) => (pretty_date(value), String::new()),
    }
}

fn join_datetime(date: &str, time: &str) -> String {
    match (date.is_empty(), time.is_empty()) {
        (true, true) => String::new(),
        (false, true) => date.to_owned(),
        (true, false) => time.to_owned(),
        (false, false) => format!("{date} · {time}"),
    }
}

fn status_pill(ui: &mut Ui, status: &str) {
    let status = status.trim();
    if status.is_empty() {
        return;
    }
    let (fill, foreground) = status_tone(status);
    ui.horizontal(|ui| {
        widgets::pill(ui, status, fill, foreground);
    });
    ui.add_space(6.0);
}

fn download_button(ui: &mut Ui, loading: bool, saving: bool) -> bool {
    if saving {
        widgets::caption(ui, "Waiting for the save location…");
        return false;
    }
    ui.add_enabled_ui(!loading, |ui| {
        apprewrite_theme::cta(ui, "Download attachment", false)
    })
    .inner
}

pub fn detail(ui: &mut Ui, state: &mut AppState) -> Option<Screen> {
    if widgets::header(
        ui,
        "Medical certificate details",
        "Private record and attachment",
        true,
        false,
    ) == HeaderAction::Back
    {
        state.back();
        return None;
    }
    super::banner(ui, state);
    widgets::error_banner(ui, state.last_error());
    if !state.is_live() {
        widgets::notice(ui, "Sign in to view medical certificate details.");
        return None;
    }
    feedback(ui, state);
    if let Some(note) = &state.mc().download_note {
        widgets::notice(ui, note);
    }
    let loading = state.mc().loading();
    let saving = state.mc().save_ticket.is_some();
    let has_error = state.mc().error.is_some();
    let detail = state.mc().detail.clone();
    let mut download = false;
    match detail {
        Some(McDetail::Npgo(row, attachments)) => {
            let application = &row.leave_application;
            theme::section(ui, "Leave application");
            widgets::card(ui, |ui| {
                field(
                    ui,
                    "Absence reason",
                    &application.absence_reason_description,
                );
                field(ui, "Absent from", &application.absence_from_description);
                field(ui, "From", &pretty_date(&application.start_date));
                field(ui, "To", &pretty_date(&application.end_date));
                if application.duration > 0 {
                    field(ui, "Duration", &format!("{} day(s)", application.duration));
                }
                if application.absence_reason_is_mc {
                    field(
                        ui,
                        "Date of issue",
                        &pretty_date(&application.date_of_issued),
                    );
                    field(ui, "MC number", &application.mc_number);
                    field(ui, "Clinic phone", &application.clinic_tel_number);
                }
                field(
                    ui,
                    "Clinic name or remarks",
                    &application.clinic_name_remarks,
                );
            });
            theme::section(ui, "Status");
            widgets::card(ui, |ui| {
                status_pill(ui, &row.leave_application_status.label);
                let (date, time) = split_datetime(&application.submission_date_time);
                field(ui, "Submitted", &join_datetime(&date, &time));
                field(
                    ui,
                    "Approval remarks",
                    &application.approval_rejection_remarks,
                );
            });
            theme::section(ui, "Attachment");
            widgets::card(ui, |ui| {
                if attachments.is_empty() {
                    widgets::caption(ui, "No attachment metadata was returned.");
                } else {
                    for attachment in &attachments {
                        field(ui, "File", &attachment.file_name);
                        field(ui, "Type", &attachment.file_type);
                        field(ui, "Size", &bytes(attachment.file_size.trim()));
                    }
                    download = download_button(ui, loading, saving);
                }
            });
        }
        Some(McDetail::Npal(row)) => {
            theme::section(ui, "Leave application");
            widgets::card(ui, |ui| {
                field(ui, "Absence reason", &row.absent_reason_desc);
                field(ui, "Absent from", &row.absent_from_desc);
                field(ui, "From", &pretty_date(&row.mc_start_date));
                field(ui, "To", &pretty_date(&row.mc_end_date));
                field(ui, "MC number", &row.mc_number);
                field(ui, "Date of issue", &pretty_date(&row.date_issued));
                field(ui, "Clinic", &row.clinic_name);
                field(ui, "Clinic phone", &row.telephone_number);
                field(ui, "Term", &row.term);
                field(ui, "Transaction number", &row.transaction_number);
            });
            theme::section(ui, "Status");
            widgets::card(ui, |ui| {
                status_pill(ui, &row.approval_status);
                field(
                    ui,
                    "Submitted",
                    &join_datetime(
                        &pretty_date(&row.submission_date),
                        row.submission_time.trim(),
                    ),
                );
                field(ui, "Approval remarks", &row.approved_reject_reason);
            });
            theme::section(ui, "Attachment");
            widgets::card(ui, |ui| {
                if row.filename.trim().is_empty() {
                    widgets::caption(ui, "No attachment was returned for this certificate.");
                } else {
                    field(ui, "File", &row.filename);
                    download = download_button(ui, loading, saving);
                }
            });
        }
        None if loading => {}
        None if !has_error => {
            widgets::empty(ui, "Select a medical certificate from the list.");
        }
        None => {}
    }
    if download {
        state.download_mc();
    }
    None
}

pub fn submit(ui: &mut Ui, state: &mut AppState) -> Option<Screen> {
    if widgets::header(
        ui,
        "Submit medical certificate",
        "Attach one JPG, JPEG or PDF up to 2 MB",
        true,
        false,
    ) == HeaderAction::Back
    {
        state.back();
        return None;
    }
    super::banner(ui, state);
    widgets::error_banner(ui, state.last_error());
    if !state.is_live() {
        widgets::notice(ui, "Sign in to submit a medical certificate.");
        return None;
    }
    feedback(ui, state);
    if state.mc().uncertain() {
        widgets::notice(
            ui,
            "NPGo did not confirm the result. Return to the medical certificate list and check both status tabs before starting another submission.",
        );
        return None;
    }
    if state.mc().loading() {
        if state.mc().writing() {
            widgets::notice(
                ui,
                "Waiting for NPGo to confirm. Do not start another submission.",
            );
        }
        return None;
    }
    if let Some(review) = state.mc().review() {
        ui.heading("Review your submission");
        application(ui, review.application());
        field(ui, "Attachment", &review.attachment().file_name);
        widgets::notice(
            ui,
            "Your form has been created but not submitted. Select Done to scan the attachment and submit to NPGo.",
        );
        if apprewrite_theme::cta(ui, "Done — submit", true) {
            state.submit_mc();
        }
        return None;
    }
    if state.mc().options.is_none() {
        if state.mc().error.is_some() && ui.button("Retry loading form").clicked() {
            state.load_mc_options();
        } else if state.mc().error.is_none() {
            state.load_mc_options();
            ui.spinner();
        }
        return None;
    }
    let mc = state.mc_mut();
    let Some(options) = &mc.options else {
        return None;
    };
    if !options.toggle.partial_validation {
        widgets::notice(ui, "NPGo has not enabled MC submission for this session.");
        return None;
    }
    let draft = &mut mc.draft;
    let reason = dropdown(
        ui,
        "Absence reason",
        &mut draft.reason,
        &options.dropdowns.reasons,
    );
    let from = dropdown(
        ui,
        "Absent from",
        &mut draft.absence_from,
        &options.dropdowns.absence_from,
    );
    if let Some(from) = from {
        field(ui, "Note", &from.notes);
    }
    text(ui, "Start date (YYYY-MM-DD)", &mut draft.start);
    text(ui, "End date (YYYY-MM-DD)", &mut draft.end);
    if let Some(duration) = draft.duration() {
        widgets::caption(ui, &format!("Duration: {duration} day(s)"));
    }
    if reason.is_some_and(|reason| reason.mc_indicator) {
        text(ui, "Date of issue (YYYY-MM-DD)", &mut draft.issued);
        text(ui, "MC number", &mut draft.number);
        text(ui, "Clinic phone", &mut draft.phone);
        ui.checkbox(&mut draft.non_singapore_phone, "Non-Singapore clinic phone");
    }
    text(ui, "Clinic name or remarks", &mut draft.clinic_remarks);
    widgets::caption(
        ui,
        "One JPG, JPEG or PDF, up to 2 MB. Live Photos are not supported.",
    );
    if let Some(file) = &mc.file {
        field(ui, "Attachment", file.name());
    }
    ui.add_enabled_ui(mc.pick_ticket.is_none(), |ui| {
        if ui.button("Choose attachment").clicked() {
            match apprewrite_platform::pick_mc_file() {
                Ok(ticket) => mc.pick_ticket = Some(ticket),
                Err(error) => mc.error = Some(error.into()),
            }
        }
        if mc.file.is_some() && ui.button("Remove attachment").clicked() {
            mc.file = None;
        }
    });
    if mc.pick_ticket.is_some() {
        ui.label("Waiting for the document picker…");
    }
    ui.checkbox(
        &mut draft.declared,
        "I declare that the details and attachment are accurate.",
    );
    if ui
        .add_enabled_ui(mc.pick_ticket.is_none(), |ui| {
            apprewrite_theme::cta(ui, "Validate and review", true)
        })
        .inner
    {
        state.create_mc();
    }
    None
}

fn dropdown<'a>(
    ui: &mut Ui,
    title: &str,
    value: &mut String,
    options: &'a [McOption],
) -> Option<&'a McOption> {
    ui.label(title);
    let find = |value: &str| {
        options
            .iter()
            .find(|option| option.field_value == value && !value.is_empty())
    };
    egui::ComboBox::from_id_salt(title)
        .selected_text(find(value).map_or("Choose…", |option| &option.description))
        .show_ui(ui, |ui| {
            for option in options
                .iter()
                .filter(|option| !option.field_value.is_empty())
            {
                ui.selectable_value(value, option.field_value.clone(), &option.description);
            }
        });
    find(value)
}

fn application(ui: &mut Ui, application: &McApplication) {
    field(ui, "From", &application.start_date);
    field(ui, "To", &application.end_date);
    if application.duration > 0 {
        field(ui, "Duration", &format!("{} day(s)", application.duration));
    }
    field(
        ui,
        "Absence reason",
        &application.absence_reason_description,
    );
    field(ui, "Absent from", &application.absence_from_description);
    if application.absence_reason_is_mc {
        field(ui, "Date of issue", &application.date_of_issued);
        field(ui, "MC number", &application.mc_number);
        field(ui, "Clinic phone", &application.clinic_tel_number);
    }
    field(
        ui,
        "Clinic name or remarks",
        &application.clinic_name_remarks,
    );
}

fn feedback(ui: &mut Ui, state: &AppState) {
    if state.mc().loading() {
        ui.spinner();
    }
    if let Some(error) = &state.mc().error {
        widgets::notice(ui, error);
    }
}

fn bytes(value: &str) -> String {
    match value.parse::<u64>() {
        Ok(0) | Err(_) => String::new(),
        Ok(size) => format!("{size} bytes"),
    }
}

fn field(ui: &mut Ui, label: &str, value: &str) {
    if !value.trim().is_empty() && !matches!(value, "1900-01-01" | "1900-01-01T00:00:00") {
        widgets::labelled(ui, label, value);
    }
}

fn text(ui: &mut Ui, title: &str, text: &mut String) {
    ui.label(title);
    ui.push_id(title, |ui| {
        ui.add(egui::TextEdit::singleline(text).desired_width(f32::INFINITY));
    });
}
