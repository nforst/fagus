//! Signs arbitrary PDF data (its cross-reference table or stream, catalog, form, page tree,
//! annotations and encryption) as an incremental update: invisibly, and in an area of its first
//! page.
#![no_main]

use std::sync::{Arc, OnceLock};

use fagus::{Date, Error, Sign, Signature};
use libfuzzer_sys::fuzz_target;

static SIGNATURE: OnceLock<Signature> = OnceLock::new();

fuzz_target!(|data: &[u8]| {
    let signature = SIGNATURE.get_or_init(|| {
        Signature::pkcs12(include_bytes!("../../tests/signing/rsa.p12"), "fagus-test-only")
            .expect("PKCS#12 file")
    });
    // As a PDF, whatever its first bytes are (seeds have the header, and their offsets stay).
    let mut pdf = Vec::with_capacity(data.len() + 9);
    if !data.starts_with(b"%PDF-") {
        pdf.extend_from_slice(b"%PDF-1.7\n");
    }
    pdf.extend_from_slice(data);
    let pdf = Arc::new(pdf);
    for signature in [
        signature.clone(),
        signature.clone().visible_at(1, 10.0, 10.0, 50.0, 20.0),
    ] {
        let result = Sign::new(Arc::clone(&pdf), signature)
            .time(Date::new(2026, 11, 29, 12, 0, 0))
            .limits(fagus_fuzz::LIMITS)
            .write();
        // Signing may fail for a reason (a PDF that cannot be read, a page it lacks, a budget that
        // ran out), but never with an internal error, which is a bug.
        if let Err(Error::Internal(message)) = result {
            panic!("internal error: {message}");
        }
    }
});
