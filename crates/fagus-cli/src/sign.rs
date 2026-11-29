//! The sign request of the worker protocol (`G`, see `docs/protocol.md`): a finished PDF signed,
//! to the header of its answer (`P` or `E`). The signature is that of a render request, with the
//! same questions to the caller (`S`, `T`, `V`).

use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::request::{Answer, Caller, SignatureRequest};

/// A sign request (the header of `G`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    id: u64,
    /// The data block of the PDF to sign.
    pdf: usize,
    signature: SignatureRequest,
    /// The user or the owner password of an encrypted PDF.
    #[serde(default)]
    password: Option<String>,
    /// The memory budget in bytes (0 for none), if not the worker's.
    #[serde(default)]
    memory_budget: Option<u64>,
    /// The time limit in milliseconds (0 for none), if not the worker's.
    #[serde(default)]
    time_limit: Option<f64>,
}

/// Signs the PDF of the request of `header` and `blobs`, asking `caller` what the signature
/// needs, within `limits` unless the request sets its own: the header of `P` with the PDF, or
/// that of `E`.
pub(crate) fn answer(
    header: Value,
    blobs: Vec<Vec<u8>>,
    limits: fagus::Limits,
    caller: Option<&Arc<dyn Caller>>,
) -> Answer {
    let id = header.get("id").and_then(Value::as_u64);
    let encrypted = header
        .get("password")
        .and_then(Value::as_str)
        .is_some_and(|password| !password.is_empty());
    let signed = sign(header, blobs, limits, caller).and_then(|sign| {
        sign.write().map_err(|error| {
            let code = match error {
                fagus::Error::MemoryBudget { .. } => Some("limit.memory"),
                fagus::Error::TimeLimit { .. } => Some("limit.time"),
                _ => None,
            };
            let message = error.to_string();
            let diagnostics: Vec<Value> = code
                .map(|code| {
                    json!({ "severity": "error", "code": code, "message": message, "source": "document", "line": 0, "column": 0 })
                })
                .into_iter()
                .collect();
            (message, diagnostics)
        })
    });
    match signed {
        Ok(output) => Answer::Pdf {
            header: json!({
                "encrypted": encrypted,
                "signed": true,
                "forms": false,
                "id": id,
                "pages": output.pages,
                "diagnostics": [],
                "timings": { "pdf": output.timings.pdf.as_secs_f64() * 1000.0 },
            }),
            pdf: output.pdf,
        },
        Err((message, diagnostics)) => Answer::Error {
            header: json!({ "id": id, "message": message, "diagnostics": diagnostics }),
        },
    }
}

/// The signing of a request.
fn sign(
    header: Value,
    blobs: Vec<Vec<u8>>,
    limits: fagus::Limits,
    caller: Option<&Arc<dyn Caller>>,
) -> Result<fagus::Sign, (String, Vec<Value>)> {
    let refuse = |message: String| (message, Vec::new());
    let request: Request =
        serde_json::from_value(header).map_err(|error| refuse(format!("invalid request: {error}")))?;
    let mut blobs: Vec<Option<Vec<u8>>> = blobs.into_iter().map(Some).collect();
    let mut take = |index: usize| {
        blobs
            .get_mut(index)
            .and_then(Option::take)
            .ok_or_else(|| format!("data block {index} is missing"))
    };
    let pdf = take(request.pdf).map_err(refuse)?;
    if request.signature.element.is_some() {
        return Err(refuse(
            "a signature of a finished PDF cannot show in an element: give an `area` of a page".to_owned(),
        ));
    }
    let signature =
        crate::request::signature(caller, request.id, request.signature, &mut take).map_err(refuse)?;
    let mut sign = fagus::Sign::new(pdf, signature);
    if let Some(password) = request.password.filter(|password| !password.is_empty()) {
        // Either password opens the PDF: it is tried as each.
        sign = sign.encryption(
            fagus::Encryption::new()
                .user_password(password.clone())
                .owner_password(password),
        );
    }
    let mut limits = limits;
    if let Some(bytes) = request.memory_budget {
        limits = limits.memory((bytes > 0).then_some(bytes));
    }
    if let Some(milliseconds) = request.time_limit {
        let limit = std::time::Duration::try_from_secs_f64(milliseconds / 1000.0)
            .map_err(|_| refuse(format!("invalid time limit `{milliseconds}`")))?;
        limits = limits.time((!limit.is_zero()).then_some(limit));
    }
    Ok(sign.limits(limits))
}
