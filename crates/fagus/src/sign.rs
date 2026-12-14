//! Signing a finished PDF (see [`Sign`]).

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Instant;

use fagus_pdf::sign::Signature;

#[cfg(feature = "encrypt")]
use crate::Encryption;
use crate::{Date, Error, Failure, Limits, Output, Timings};

/// A finished PDF to sign, made by Fagus earlier or by any other program: it is signed as it is,
/// as an incremental update, so that the PDF given stays byte for byte the start of the signed
/// one, as for an invoice stored when it was issued and signed later.
///
/// ```no_run
/// use fagus::{Sign, Signature};
///
/// let invoice = std::fs::read("rechnung.pdf").unwrap();
/// let signature = Signature::pkcs12(&std::fs::read("firma.p12").unwrap(), "secret").unwrap();
/// let output = Sign::new(invoice, signature.reason("Rechnung")).write().unwrap();
/// std::fs::write("rechnung-signiert.pdf", output.pdf).unwrap();
/// ```
///
/// A PDF signed already gets another signature beside the ones it has, which stay valid; one
/// certified to allow no changes is refused, as is a certification ([`Signature::certify`]) of a
/// PDF signed already. A visible signature shows in an area of a page
/// ([`Signature::visible_at`]); [`Signature::visible_on`] is refused, as there is no HTML to find
/// the element in. An encrypted PDF needs one of its passwords (`Sign::encryption`, with the
/// feature `encrypt`), the owner password if its permissions forbid adding form fields; without
/// the feature, it is refused. A PDF/A stays the PDF/A it was, and a PDF/UA stays PDF/UA: a
/// visible signature of a tagged PDF is tagged.
#[derive(Clone)]
pub struct Sign {
    pdf: Arc<Vec<u8>>,
    signature: Signature,
    #[cfg(feature = "encrypt")]
    encryption: Option<Encryption>,
    time: Option<Date>,
    limits: Option<Limits>,
}

impl std::fmt::Debug for Sign {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The size of the PDF, not its bytes; the signature without its key.
        #[cfg(feature = "encrypt")]
        let encrypted = self.encryption.is_some();
        #[cfg(not(feature = "encrypt"))]
        let encrypted = false;
        formatter
            .debug_struct("Sign")
            .field("pdf", &format!("{} bytes", self.pdf.len()))
            .field("signature", &self.signature)
            .field("encrypted", &encrypted)
            .field("time", &self.time)
            .field("limits", &self.limits)
            .finish()
    }
}

impl Sign {
    /// The PDF `pdf`, to sign with `signature`.
    pub fn new(pdf: impl Into<Arc<Vec<u8>>>, signature: Signature) -> Self {
        Self {
            pdf: pdf.into(),
            signature,
            #[cfg(feature = "encrypt")]
            encryption: None,
            time: None,
            limits: None,
        }
    }

    /// The passwords of an encrypted PDF: its user or its owner password, either opens it.
    #[cfg(feature = "encrypt")]
    #[must_use]
    pub fn encryption(mut self, encryption: Encryption) -> Self {
        self.encryption = Some(encryption);
        self
    }

    /// The time of signing, unless the signature has its own ([`Signature::time`]); now if not
    /// set.
    #[must_use]
    pub fn time(mut self, time: Date) -> Self {
        self.time = Some(time);
        self
    }

    /// The memory budget and the time limit of the signing ([`Limits::new`] if not set): the PDF
    /// counts against the budget, and the time is checked between the steps of the signing,
    /// the answers of a signer or a timestamp authority included.
    #[must_use]
    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = Some(limits);
        self
    }

    /// Signs the PDF, on this thread: the [`Output`] has the signed PDF, its number of pages,
    /// whether it is encrypted and has fields to fill in, and the time it took (`timings.pdf`). Fails with [`crate::PdfError::Sign`], saying why, or
    /// when the budget or the time runs out.
    pub fn write(&self) -> Result<Output, Error> {
        let start = Instant::now();
        let limits = self.limits.unwrap_or_default();
        let time = self.time.unwrap_or_else(Date::now);
        let budget = fagus_dom::budget::Budget::new(limits.memory_budget(), limits.time_limit(), start);
        let signed = std::panic::catch_unwind(AssertUnwindSafe(|| {
            fagus_dom::budget::run(budget, || {
                fagus_pdf::sign::sign_existing(
                    &self.pdf,
                    &self.signature,
                    time,
                    #[cfg(feature = "encrypt")]
                    self.encryption.as_ref(),
                )
            })
        }))
        .map_err(|panic| {
            let message = panic
                .downcast_ref::<&str>()
                .map(|message| (*message).to_owned())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a panic".to_owned());
            Error::Internal(message)
        })?
        .map_err(|exceeded| Failure::exceeded(exceeded).error)??;
        Ok(Output {
            pdf: signed.pdf,
            pages: signed.pages,
            encrypted: signed.encrypted,
            forms: signed.forms,
            timings: Timings {
                pdf: start.elapsed(),
                ..Timings::default()
            },
            ..Output::default()
        })
    }
}

/// Signs the finished PDF `pdf` with `signature`, now (see [`Sign`]).
///
/// ```no_run
/// let invoice = std::fs::read("rechnung.pdf").unwrap();
/// let signature = fagus::Signature::pkcs12(&std::fs::read("firma.p12").unwrap(), "secret").unwrap();
/// let output = fagus::sign(invoice, &signature).unwrap();
/// std::fs::write("rechnung-signiert.pdf", output.pdf).unwrap();
/// ```
pub fn sign(pdf: impl Into<Arc<Vec<u8>>>, signature: &Signature) -> Result<Output, Error> {
    Sign::new(pdf, signature.clone()).write()
}
