//! Signing finished PDFs: ones Fagus rendered earlier and ones other programs wrote, signed as
//! they are, as an incremental update, checked with the test CA (by `tests/signing/verify.py`,
//! where Python and OpenSSL are installed) and with qpdf where it is installed. Where a visible
//! signature lands on turned and cropped pages, and the PDFs and signatures that are refused.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use fagus::{Certification, Date, Document, Encryption, Engine, Error, Limits, PdfError, Sign, Signature};

const CREATED: Date = Date::new(2026, 11, 29, 12, 0, 0);
const PASSWORD: &str = "fagus-test-only";

fn engine() -> Engine {
    let mut engine = Engine::new();
    engine
        .add_font_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fonts"))
        .expect("fonts");
    engine
}

fn render(document: Document) -> Vec<u8> {
    engine().render(&document.created(CREATED)).expect("rendered").pdf
}

fn invoice() -> Document {
    Document::html("<!doctype html><html lang=de><title>Rechnung</title><h1>Rechnung 2026-0042</h1>")
}

fn signing(name: &str) -> PathBuf {
    PathBuf::from(format!(
        "{}/../../tests/signing/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
}

fn signature() -> Signature {
    Signature::pkcs12(&std::fs::read(signing("rsa.p12")).expect("rsa.p12"), PASSWORD).expect("PKCS#12 file")
}

fn sign(pdf: &[u8], signature: Signature) -> Result<Vec<u8>, Error> {
    Sign::new(pdf.to_vec(), signature)
        .time(CREATED)
        .write()
        .map(|output| output.pdf)
}

/// A PDF file of `objects` (numbered from 1, the first the catalog), with a cross-reference
/// table, as another program could have written it.
fn handmade(objects: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// A content stream object that writes `text` in Helvetica.
fn text_stream(text: &str) -> String {
    let content = format!("BT /F1 12 Tf 20 20 Td ({text}) Tj ET");
    format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len())
}

/// Three pages: the first upright with a link and a form field, the second turned with
/// `/Rotate 90` and cropped, the third landscape and turned by -90 degrees, with the media box of
/// the first two inherited from the page tree.
fn turned() -> Vec<u8> {
    handmade(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [10 0 R] >> >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 200 300] \
         /Resources << /Font << /F1 9 0 R >> >> >>",
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R /Annots [11 0 R 10 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /Contents 7 0 R /Rotate 90 /CropBox [10 20 190 280] >>",
        "<< /Type /Page /Parent 2 0 R /Contents 8 0 R /MediaBox [0 0 400 250] /Rotate -90 >>",
        &text_stream("Erste Seite"),
        &text_stream("Zweite Seite"),
        &text_stream("Dritte Seite"),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        "<< /FT /Tx /T (name) /Type /Annot /Subtype /Widget /Rect [20 100 180 120] /P 3 0 R >>",
        "<< /Type /Annot /Subtype /Link /Rect [20 20 100 40] /A << /S /URI /URI (https://example.com/) >> >>",
    ])
}

struct Temporary(PathBuf);

impl Temporary {
    fn new(data: &[u8]) -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "fagus-sign-{}-{}.pdf",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, data).expect("written");
        Self(path)
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The last signature of `pdf` checked with OpenSSL against the test CA, where Python and OpenSSL
/// are installed.
fn verified(pdf: &[u8]) {
    let file = Temporary::new(pdf);
    let Ok(output) = Command::new("python3")
        .arg(signing("verify.py"))
        .arg(&file.0)
        .output()
    else {
        eprintln!("Python is not installed; the signatures are not checked with OpenSSL");
        return;
    };
    assert!(
        output.status.success(),
        "verify.py: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn qpdf_check(pdf: &[u8]) {
    let file = Temporary::new(pdf);
    let Ok(output) = Command::new("qpdf").arg("--check").arg(&file.0).output() else {
        eprintln!("qpdf is not installed; the signed PDFs are not checked with it");
        return;
    };
    let report =
        String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && report.contains("No syntax or stream encoding errors"),
        "qpdf --check: {report}"
    );
}

fn sign_error(result: Result<Vec<u8>, Error>) -> String {
    match result {
        Err(Error::Pdf(PdfError::Sign(message))) => message,
        other => panic!("not refused with a reason: {:?}", other.map(|pdf| pdf.len())),
    }
}

#[test]
fn signs_a_pdf_fagus_rendered_earlier_as_it_is() {
    let pdf = render(invoice());
    let output = Sign::new(pdf.clone(), signature().reason("Rechnung"))
        .time(CREATED)
        .write()
        .expect("signed");
    assert!(
        output.pdf.starts_with(&pdf),
        "the stored PDF is the start of the signed one"
    );
    assert_eq!(output.pages, 1);
    verified(&output.pdf);
    qpdf_check(&output.pdf);

    // The function signs now, as the builder does without a time.
    let now = fagus::sign(pdf.clone(), &signature()).expect("signed");
    assert!(now.pdf.starts_with(&pdf));
    verified(&now.pdf);
}

#[test]
fn signs_again_beside_the_signatures_a_pdf_has() {
    let once = sign(&render(invoice()), signature()).expect("signed");
    let ecdsa = Signature::pkcs12(&std::fs::read(signing("ecdsa.p12")).expect("ecdsa.p12"), PASSWORD)
        .expect("PKCS#12 file");
    let twice = sign(&once, ecdsa).expect("signed again");
    assert!(twice.starts_with(&once));
    verified(&twice);
    qpdf_check(&twice);
}

#[test]
fn signs_pdfs_other_programs_wrote_and_keeps_their_form() {
    let pdf = turned();
    let output = Sign::new(pdf.clone(), signature())
        .time(CREATED)
        .write()
        .expect("signed");
    assert!(output.pdf.starts_with(&pdf));
    assert_eq!(output.pages, 3);
    verified(&output.pdf);
    qpdf_check(&output.pdf);
    let update = String::from_utf8_lossy(&output.pdf[pdf.len()..]).into_owned();
    // The form keeps its text field beside the new signature field, and the first page its link.
    assert!(update.contains("/Fields[10 0 R "), "{update}");
    assert!(update.contains("/Annots[11 0 R 10 0 R "), "{update}");
}

#[test]
fn places_a_visible_signature_on_turned_and_cropped_pages() {
    let pdf = turned();
    // The second page is turned a quarter clockwise and cropped to [10 20 190 280]: from its top
    // left corner as it shows, the area runs up the left edge of the crop box.
    let signed = sign(&pdf, signature().visible_at(2, 10.0, 5.0, 40.0, 20.0)).expect("signed");
    verified(&signed);
    let update = String::from_utf8_lossy(&signed[pdf.len()..]).into_owned();
    assert!(update.contains("/Rect[15 30 35 70]/P 4 0 R"), "{update}");
    // The third, turned by -90 degrees, has its own media box of [0 0 400 250].
    let signed = sign(&pdf, signature().visible_at(3, 10.0, 5.0, 40.0, 20.0)).expect("signed");
    let update = String::from_utf8_lossy(&signed[pdf.len()..]).into_owned();
    assert!(update.contains("/Rect[375 200 395 240]/P 5 0 R"), "{update}");
    qpdf_check(&signed);
}

#[test]
fn refuses_what_it_cannot_sign_and_says_why() {
    let pdf = render(invoice());
    let error = sign_error(sign(&pdf, signature().visible_on("signature")));
    assert!(error.contains("an area of a page instead"), "{error}");

    let error = sign_error(sign(&pdf, signature().visible_at(2, 10.0, 10.0, 50.0, 20.0)));
    assert!(error.contains("not on a page"), "{error}");

    let certified = sign(&pdf, signature().certify(Certification::NoChanges)).expect("certified");
    let error = sign_error(sign(&certified, signature()));
    assert!(error.contains("allow no changes"), "{error}");

    let signed = sign(&pdf, signature()).expect("signed");
    let error = sign_error(sign(&signed, signature().certify(Certification::FillForms)));
    assert!(error.contains("must be the first signature"), "{error}");

    let error = sign_error(sign(b"%PDF-1.7\nnot a PDF", signature()));
    assert!(error.contains("cross-reference"), "{error}");
}

#[test]
fn signs_encrypted_pdfs_with_one_of_their_passwords() {
    let encryption = Encryption::new().user_password("öffnen").owner_password("ändern");
    let pdf = render(invoice().encrypt(encryption.clone()));
    let error = sign_error(sign(&pdf, signature()));
    assert!(error.contains("password was not given"), "{error}");
    for password in [
        Encryption::new().user_password("öffnen"),
        Encryption::new().owner_password("ändern"),
    ] {
        let output = Sign::new(pdf.clone(), signature())
            .encryption(password)
            .time(CREATED)
            .write()
            .expect("signed");
        assert!(output.pdf.starts_with(&pdf));
        assert_eq!(output.pages, 1);
    }
}

#[test]
fn ends_a_signing_whose_budget_or_time_runs_out() {
    let pdf = render(invoice());
    let result = Sign::new(pdf.clone(), signature())
        .limits(Limits::new().memory(Some(1024)))
        .write();
    assert!(
        matches!(result, Err(Error::MemoryBudget { budget: 1024, .. })),
        "{:?}",
        result.map(|output| output.pdf.len())
    );

    // A timestamp authority slower than the time limit.
    let slow = signature().timestamp(|_: &[u8]| -> Result<Vec<u8>, String> {
        std::thread::sleep(Duration::from_millis(300));
        Err("too late".to_owned())
    });
    let result = Sign::new(pdf, slow)
        .limits(Limits::new().time(Some(Duration::from_millis(100))))
        .write();
    assert!(
        matches!(result, Err(Error::TimeLimit { .. })),
        "{:?}",
        result.map(|output| output.pdf.len())
    );
}
