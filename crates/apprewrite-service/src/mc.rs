//! MC operations use the active session worker but never enter its shared event log.
use std::{fmt, sync::Arc};

pub use apprewrite_core::mc::{
    McApplication, McDetail, McDownload, McDraft, McFile, McFilters, McFormOptions, McLists,
    McNpalRow, McOption, McTab, PendingMc,
};
use apprewrite_core::{ApiClient, Error, Result};

pub(crate) const LABEL: &str = "Medical certificates";
/// A write may have reached the server; the screen must not offer a retry.
pub(crate) const WRITE_UNCERTAIN: &str =
    "NPGo did not confirm the result. Check both status tabs before starting a new submission.";

pub(crate) enum Request {
    List(McTab, McFilters),
    NpgoDetail(String),
    NpalDetail(McNpalRow),
    Download(Download),
    Options,
    Create {
        application: McApplication,
        file: Arc<McFile>,
        is_singapore: bool,
    },
    Submit(Box<PendingMc>),
}

/// Which detail row's attachment to fetch. The downloaded bytes never enter
/// the shared event log or a persisted draft.
pub(crate) enum Download {
    Npal(Box<McNpalRow>),
    Npgo {
        id: String,
        name: String,
        file_type: String,
    },
}

pub(crate) enum Response {
    List(McLists),
    Detail(McDetail),
    Downloaded(McDownload),
    Options(McFormOptions),
    Created(PendingMc),
    /// `IsAllowed` completed the flow; `success` carries the server's
    /// `IsSuccess` verdict and `message` its `ErrMsg`.
    Submitted {
        success: bool,
        message: String,
    },
}

macro_rules! private_debug {
    ($($type:ty),+) => {$(
        impl fmt::Debug for $type {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($type), "(private MC data)"))
            }
        }
    )+};
}
private_debug!(Request, Response);

pub(crate) async fn execute(client: &ApiClient, request: Request) -> Result<Response> {
    let client = client.mc_client().await?;
    Ok(match request {
        Request::List(tab, filters) => Response::List(client.mc_list(tab, &filters).await?),
        Request::NpgoDetail(id) => Response::Detail(client.mc_npgo_detail(&id).await?),
        Request::NpalDetail(row) => Response::Detail(client.mc_npal_detail(row).await?),
        Request::Download(download) => Response::Downloaded(match download {
            Download::Npal(row) => client.mc_download_npal(&row).await?,
            Download::Npgo {
                id,
                name,
                file_type,
            } => client.mc_download_npgo(&id, &name, &file_type).await?,
        }),
        Request::Options => Response::Options(McFormOptions {
            dropdowns: client.mc_dropdowns().await?,
            toggle: client.mc_edit_feature().await?,
        }),
        Request::Create {
            application,
            file,
            is_singapore,
        } => {
            // Fetch a session guid immediately before validation. Never retry create.
            let feature = client.mc_edit_feature().await?;
            let valid = client
                .mc_validate(application, &file, is_singapore, &feature)
                .await?;
            Response::Created(client.mc_create(valid).await.map_err(write_error)?)
        }
        Request::Submit(pending) => {
            if !client
                .mc_summary_feature(&pending)
                .await?
                .partial_validation
            {
                return Err(Error::Other(
                    "MC submission is not available for this session.".into(),
                ));
            }
            let result = client
                .mc_scan_and_submit(&pending)
                .await
                .map_err(write_error)?;
            if !result.is_allowed {
                return Err(Error::McRejected {
                    message: if result.err_msg.trim().is_empty() {
                        "NPGo did not allow the medical certificate submission.".into()
                    } else {
                        result.err_msg
                    },
                    is_file_error: false,
                });
            }
            // The captured page navigates to the submission tab when
            // `IsAllowed` is true but `IsSuccess` is false, so a rejected scan
            // is a completed flow rather than a retryable network failure.
            Response::Submitted {
                success: result.is_success,
                message: result.err_msg,
            }
        }
    })
}

fn write_error(error: Error) -> Error {
    match error {
        Error::McRejected { .. } | Error::NotLoggedIn => error,
        _ => Error::Other(WRITE_UNCERTAIN.into()),
    }
}
