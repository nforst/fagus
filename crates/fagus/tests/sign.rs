//! Signing finished PDFs: ones Fagus rendered earlier and ones other programs wrote, signed as
//! they are, as an incremental update, checked with the test CA (by `tests/signing/verify.py`,
//! where Python and OpenSSL are installed) and with qpdf where it is installed. Where a visible
//! signature lands on turned and cropped pages, and the PDFs and signatures that are refused.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

#[cfg(feature = "encrypt")]
use fagus::Encryption;
use fagus::{Certification, Date, Document, Engine, Error, Limits, PdfError, Sign, Signature};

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

/// A PDF 1.5 file as other programs write them, with object streams: `objects` (numbered from
/// 1, the first the catalog) at offsets, `packed` (numbered on from there) in an object stream,
/// and a cross-reference stream, both compressed with Flate.
fn packed(objects: &[&str], packed: &[String]) -> Vec<u8> {
    use std::fmt::Write as _;
    use std::io::Write as _;
    let deflate = |data: &[u8]| {
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(data).expect("written");
        encoder.finish().expect("written")
    };
    let mut out = b"%PDF-1.5\n".to_vec();
    // Type 1 rows (offsets) and type 2 rows (object stream, index), by number.
    let mut rows: Vec<(u8, usize, usize)> = vec![(0, 0, 0)];
    for (index, object) in objects.iter().enumerate() {
        rows.push((1, out.len(), 0));
        out.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let first_packed = objects.len() + 1;
    let stream_number = first_packed + packed.len();
    let mut header = String::new();
    let mut bodies = String::new();
    for (index, object) in packed.iter().enumerate() {
        write!(header, "{} {} ", first_packed + index, bodies.len()).expect("written");
        bodies.push_str(object);
        bodies.push('\n');
        rows.push((2, stream_number, index));
    }
    let data = deflate(format!("{header}{bodies}").as_bytes());
    rows.push((1, out.len(), 0));
    out.extend(
        format!(
            "{stream_number} 0 obj\n<< /Type /ObjStm /N {} /First {} /Filter /FlateDecode /Length {} >>\nstream\n",
            packed.len(),
            header.len(),
            data.len()
        )
        .as_bytes(),
    );
    out.extend(&data);
    out.extend(b"\nendstream\nendobj\n");
    let xref = out.len();
    rows.push((1, xref, 0));
    let table: Vec<u8> = rows
        .iter()
        .flat_map(|&(kind, second, third)| {
            let mut row = vec![kind];
            row.extend(&u32::try_from(second).expect("offset").to_be_bytes());
            row.extend(&u16::try_from(third).expect("index").to_be_bytes());
            row
        })
        .collect();
    let data = deflate(&table);
    out.extend(
        format!(
            "{} 0 obj\n<< /Type /XRef /Size {} /W [1 4 2] /Root 1 0 R /Filter /FlateDecode /Length {} >>\nstream\n",
            rows.len() - 1,
            rows.len(),
            data.len()
        )
        .as_bytes(),
    );
    out.extend(&data);
    out.extend(format!("\nendstream\nendobj\nstartxref\n{xref}\n%%EOF\n").as_bytes());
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
    // Its text field is a field to fill in.
    assert!(output.forms && !output.encrypted);
    verified(&output.pdf);
    qpdf_check(&output.pdf);
    let update = String::from_utf8_lossy(&output.pdf[pdf.len()..]).into_owned();
    // The form keeps its text field beside the new signature field, and the first page its link.
    assert!(update.contains("/Fields[10 0 R "), "{update}");
    assert!(update.contains("/Annots[11 0 R 10 0 R "), "{update}");
}

#[test]
fn signs_pdfs_qpdf_wrote_with_object_streams() {
    // qpdf compresses its cross-reference streams with a PNG predictor, as Acrobat does.
    let input = Temporary::new(&sign(&render(invoice()), signature()).expect("signed"));
    let output = Temporary::new(b"");
    let Ok(status) = Command::new("qpdf")
        .args(["--object-streams=generate", "--deterministic-id"])
        .arg(&input.0)
        .arg(&output.0)
        .status()
    else {
        eprintln!("qpdf is not installed; PDFs with its object streams are not signed");
        return;
    };
    assert!(status.success());
    let pdf = std::fs::read(&output.0).expect("written");
    assert!(
        String::from_utf8_lossy(&pdf).contains("/Predictor 12"),
        "qpdf wrote a predictor"
    );
    let output = Sign::new(pdf.clone(), signature())
        .time(CREATED)
        .write()
        .expect("signed");
    assert!(output.pdf.starts_with(&pdf));
    assert_eq!(output.pages, 1);
    verified(&output.pdf);
    qpdf_check(&output.pdf);
    // qpdf keeps the field of the first signature in an object stream (its rewrite broke the
    // signature itself): the new one is the second field.
    let update = String::from_utf8_lossy(&output.pdf[pdf.len()..]).into_owned();
    assert!(update.contains("/T(Signature2)"), "{update}");
}

#[test]
fn reads_each_object_once_however_often_it_is_used() {
    use std::fmt::Write as _;
    // 3,000 pages that share a media box with 2 MB after it, and 3,000 fields that inherit a
    // signature of 2 MB: each read on its own, that was gigabytes to scan and copy.
    let count = 3_000;
    let padding = "0".repeat(2 << 20);
    let mut kids = String::new();
    let mut fields = String::new();
    for index in 0..count {
        write!(kids, "{} 0 R ", 6 + index).expect("written");
        write!(fields, "{} 0 R ", 6 + count + index).expect("written");
    }
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /SigFlags 3 >> >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {count} >>"),
        format!("[0 0 200 200]\n%{padding}"),
        format!(
            "<< /T (Freigabe) /FT /Sig /Kids [{fields}] /V << /Type /Sig /Filter /Adobe.PPKLite \
             /SubFilter /ETSI.CAdES.detached /ByteRange [0 0 0 0] /Contents <{padding}> >> >>"
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    for _ in 0..count {
        objects.push("<< /Type /Page /Parent 2 0 R /MediaBox 3 0 R /Resources << >> >>".to_owned());
    }
    for index in 0..count {
        objects.push(format!("<< /T (f{index}) /Parent 4 0 R >>"));
    }
    let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
    let pdf = handmade(&objects);
    let output = Sign::new(pdf.clone(), signature())
        .time(CREATED)
        .limits(Limits::new().time(Some(Duration::from_secs(20))))
        .write()
        .expect("signed within the time limit");
    assert_eq!(output.pages, count);
    assert!(output.pdf.starts_with(&pdf));
}

#[test]
fn names_the_field_after_those_the_form_has_quickly() {
    use std::fmt::Write as _;
    // 80,000 fields named `Signature1` on: the new one is the next, found without comparing
    // each name with each.
    let count = 80_000;
    let mut fields = String::new();
    let mut objects = vec![
        String::new(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
    ];
    objects.push("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> >>".to_owned());
    for index in 0..count {
        write!(fields, "{} 0 R ", 4 + index).expect("written");
        objects.push(format!("<< /FT /Tx /T (Signature{}) >>", index + 1));
    }
    objects[0] = format!("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [{fields}] >> >>");
    let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
    let pdf = handmade(&objects);
    let output = Sign::new(pdf.clone(), signature())
        .time(CREATED)
        .limits(Limits::new().time(Some(Duration::from_secs(10))))
        .write()
        .expect("signed within the time limit");
    let update = String::from_utf8_lossy(&output.pdf[pdf.len()..]).into_owned();
    assert!(update.contains("/T(Signature80001)"), "{}", &update[..200]);
}

#[test]
fn reads_each_object_stream_once() {
    use std::fmt::Write as _;
    // 20,000 fields in one object stream: each read on its own, the stream was decoded for each.
    let count = 20_000;
    let fields: Vec<String> = (0..count)
        .map(|index| format!("<< /FT /Tx /T (f{index}) >>"))
        .collect();
    let references = (0..count).fold(String::new(), |mut references, index| {
        write!(references, "{} 0 R ", index + 4).expect("written");
        references
    });
    let catalog = format!("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [{references}] >> >>");
    let pdf = packed(
        &[
            &catalog,
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> >>",
        ],
        &fields,
    );
    let output = Sign::new(pdf.clone(), signature())
        .time(CREATED)
        .limits(Limits::new().time(Some(Duration::from_secs(20))))
        .write()
        .expect("signed within the time limit");
    assert!(output.pdf.starts_with(&pdf));
    let update = String::from_utf8_lossy(&output.pdf[pdf.len()..]).into_owned();
    assert!(update.contains("/T(Signature1)"), "{update}");
    qpdf_check(&output.pdf);
}

#[test]
fn decodes_streams_within_the_memory_budget() {
    use std::io::Write as _;
    // A cross-reference stream of a few kilobytes that decompresses to 32 MiB: its rows, then
    // zeros (rows of free objects), as a PDF bomb has them.
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> >>",
    ];
    let mut pdf = b"%PDF-1.5\n".to_vec();
    let mut rows = vec![0_u8; 7];
    for (index, object) in objects.iter().enumerate() {
        rows.push(1);
        rows.extend(&u32::try_from(pdf.len()).expect("offset").to_be_bytes());
        rows.extend([0, 0]);
        pdf.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    rows.push(1);
    rows.extend(&u32::try_from(xref).expect("offset").to_be_bytes());
    rows.extend([0, 0]);
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(&rows).expect("written");
    let zeros = vec![0; 1 << 20];
    for _ in 0..32 {
        encoder.write_all(&zeros).expect("written");
    }
    let data = encoder.finish().expect("written");
    pdf.extend(
        format!(
            "4 0 obj\n<< /Type /XRef /Size 5 /W [1 4 2] /Root 1 0 R /Filter /FlateDecode /Length {} >>\nstream\n",
            data.len()
        )
        .as_bytes(),
    );
    pdf.extend(&data);
    pdf.extend(format!("\nendstream\nendobj\nstartxref\n{xref}\n%%EOF\n").as_bytes());

    let budget = 8 << 20;
    let result = Sign::new(pdf.clone(), signature())
        .time(CREATED)
        .limits(Limits::new().memory(Some(budget)))
        .write();
    assert!(
        matches!(
            result,
            Err(Error::MemoryBudget {
                budget: 8_388_608,
                ..
            })
        ),
        "{:?}",
        result.map(|output| output.pdf.len())
    );
    // With room for it, the file is signed.
    let output = Sign::new(pdf.clone(), signature())
        .time(CREATED)
        .limits(Limits::new().memory(Some(256 << 20)))
        .write()
        .expect("signed");
    assert!(output.pdf.starts_with(&pdf));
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

/// A page of `annotations` with the form `fields`, and the objects after them from 4 on.
fn with_form(fields: &str, annotations: &str, more: &[&str]) -> Vec<u8> {
    let catalog = format!("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields {fields} /SigFlags 3 >> >>");
    let page = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> /Annots {annotations} >>"
    );
    let mut objects = vec![
        catalog.as_str(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        page.as_str(),
    ];
    objects.extend_from_slice(more);
    handmade(&objects)
}

/// The dictionary of a signature (made by another program, its value left out), certifying
/// with `/P` `permissions` if any.
fn signature_dictionary(permissions: Option<u8>) -> String {
    let reference = permissions.map_or_else(String::new, |p| {
        format!(
            " /Reference [<< /Type /SigRef /TransformMethod /DocMDP /TransformParams \
             << /Type /TransformParams /P {p} /V /1.2 >> >>]"
        )
    });
    format!(
        "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /ETSI.CAdES.detached{reference} \
         /ByteRange [0 0 0 0] /Contents <00> >>"
    )
}

#[test]
fn finds_the_signatures_of_fields_inside_other_fields() {
    // A signed field that is the kid of another: a certification must still be the first.
    let signed = signature_dictionary(None);
    let pdf = with_form(
        "[4 0 R]",
        "[5 0 R]",
        &[
            "<< /T (Freigabe) /FT /Sig /Kids [5 0 R] >>",
            "<< /Parent 4 0 R /T (Leitung) /V 6 0 R /Type /Annot /Subtype /Widget /Rect [0 0 0 0] /P 3 0 R >>",
            &signed,
        ],
    );
    let error = sign_error(sign(&pdf, signature().certify(Certification::FillForms)));
    assert!(error.contains("must be the first signature"), "{error}");
    // Signed beside it, the new field is `Signature1`: the kid's name is `Freigabe.Leitung`.
    let output = sign(&pdf, signature()).expect("signed");
    let update = String::from_utf8_lossy(&output[pdf.len()..]).into_owned();
    assert!(update.contains("/T(Signature1)"), "{update}");
    assert!(update.contains("/Fields[4 0 R 8 0 R]"), "{update}");
    verified(&output);

    // A field among its own kids, and a kid in /Fields too: each counts once.
    let pdf = with_form("[4 0 R]", "[]", &["<< /T (a) /FT /Tx /Kids [4 0 R] >>"]);
    verified(&sign(&pdf, signature()).expect("signed"));
    let pdf = with_form(
        "[4 0 R 5 0 R]",
        "[5 0 R]",
        &[
            "<< /T (Zahlung) /FT /Btn /Ff 49152 /V /Karte /Kids [5 0 R] >>",
            "<< /Parent 4 0 R /Type /Annot /Subtype /Widget /Rect [10 10 30 30] /P 3 0 R /AS /Karte >>",
        ],
    );
    let output = Sign::new(pdf.clone(), signature())
        .time(CREATED)
        .write()
        .expect("signed");
    assert!(output.forms);
    verified(&output.pdf);
}

#[test]
fn certifies_pdfs_whose_fields_are_filled_in() {
    // A text field with a value, inherited by its kid: filled in, not signed.
    let pdf = with_form(
        "[4 0 R]",
        "[5 0 R]",
        &[
            "<< /T (Name) /FT /Tx /V (Max) /Kids [5 0 R] >>",
            "<< /Parent 4 0 R /T (Vorname) /Type /Annot /Subtype /Widget /Rect [10 10 100 30] /P 3 0 R >>",
        ],
    );
    let signed = sign(&pdf, signature().certify(Certification::FillForms)).expect("certified");
    let update = String::from_utf8_lossy(&signed[pdf.len()..]).into_owned();
    assert!(update.contains("/TransformMethod/DocMDP"), "{update}");
    verified(&signed);
}

#[test]
fn finds_certifications_named_by_indirect_permissions() {
    let certifying = signature_dictionary(Some(2));
    let pdf = handmade(&[
        "<< /Type /Catalog /Pages 2 0 R /Perms 4 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> >>",
        "<< /DocMDP 5 0 R >>",
        &certifying,
    ]);
    let error = sign_error(sign(&pdf, signature().certify(Certification::Annotate)));
    assert!(error.contains("the PDF is certified already"), "{error}");
}

#[test]
fn respects_certifications_and_locks_however_they_are_written() {
    // A certified PDF, its signature 6 in the field 4 on the page, and `objects` from 7 on.
    let certified = |signature: &str, field: &str, objects: &[&str]| {
        let catalog = "<< /Type /Catalog /Pages 2 0 R /Perms << /DocMDP 6 0 R >> \
                       /AcroForm << /Fields [4 0 R] /SigFlags 3 >> >>";
        let mut all = vec![
            catalog,
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> /Annots [4 0 R] >>",
            field,
            "<< >>",
            signature,
        ];
        all.extend_from_slice(objects);
        handmade(&all)
    };
    let field =
        "<< /FT /Sig /T (Signature1) /V 6 0 R /Type /Annot /Subtype /Widget /Rect [0 0 0 0] /P 3 0 R >>";
    let sig = |reference: &str| {
        format!(
            "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /ETSI.CAdES.detached /Reference {reference} \
             /ByteRange [0 0 0 0] /Contents <00> >>"
        )
    };
    let field_mdp = "<< /Type /SigRef /TransformMethod /FieldMDP \
                     /TransformParams << /Type /TransformParams /Action /All /V /1.2 >> >>";
    let doc_mdp = |p: &str| {
        format!(
            "<< /Type /SigRef /TransformMethod /DocMDP /TransformParams << /Type /TransformParams{p} /V /1.2 >> >>"
        )
    };
    let refused = "allow no changes";
    let locks = "locks it against changes";
    let unreadable = "cannot be read";
    for (pdf, expected) in [
        // The `DocMDP` reference after one of `FieldMDP`.
        (
            certified(&sig(&format!("[{field_mdp} {}]", doc_mdp(" /P 1"))), field, &[]),
            Some(refused),
        ),
        // The references, the reference and its parameters each an object of their own.
        (
            certified(
                &sig("7 0 R"),
                field,
                &[
                    "[8 0 R]",
                    "<< /Type /SigRef /TransformMethod /DocMDP /TransformParams 9 0 R >>",
                    "<< /P 1 >>",
                ],
            ),
            Some(refused),
        ),
        // A certification without its reference, or with a /P that is none.
        (certified(&sig("[]"), field, &[]), Some(unreadable)),
        (
            certified(&sig(&format!("[{}]", doc_mdp(" /P 7"))), field, &[]),
            Some(unreadable),
        ),
        // Without /P, filling in forms and signing.
        (certified(&sig(&format!("[{}]", doc_mdp(""))), field, &[]), None),
        (
            certified(&sig(&format!("[{field_mdp} {}]", doc_mdp(" /P 2"))), field, &[]),
            None,
        ),
        // PDF 2.0: a signed field that locks the document, by its /Lock or its signature.
        (
            certified(
                &sig(&format!("[{}]", doc_mdp(" /P 3"))),
                "<< /FT /Sig /T (Signature1) /V 6 0 R /Lock 7 0 R /Type /Annot /Subtype /Widget \
                 /Rect [0 0 0 0] /P 3 0 R >>",
                &["<< /Type /SigFieldLock /Action /All /P 1 >>"],
            ),
            Some(locks),
        ),
        (
            certified(
                &sig(&format!(
                    "[{} << /Type /SigRef /TransformMethod /FieldMDP /TransformParams \
                     << /Action /All /P 1 >> >>]",
                    doc_mdp(" /P 2")
                )),
                field,
                &[],
            ),
            Some(locks),
        ),
    ] {
        match expected {
            Some(expected) => {
                let error = sign_error(sign(&pdf, signature()));
                assert!(error.contains(expected), "{error}");
            }
            None => verified(&sign(&pdf, signature()).expect("signed")),
        }
    }
}

#[test]
fn refuses_boxes_and_units_that_are_no_finite_numbers() {
    for page in [
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 inf 200] /Resources << >> >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /CropBox [0 0 1e39 200] /Resources << >> >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /UserUnit NaN /Resources << >> >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Rotate inf /Resources << >> >>",
    ] {
        let pdf = handmade(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            page,
        ]);
        let error = sign_error(sign(&pdf, signature().visible_at(1, 10.0, 10.0, 50.0, 20.0)));
        assert!(error.contains("of page 1 cannot be read"), "{page}: {error}");
        // Invisible, the signature needs nothing of the page's boxes.
        verified(&sign(&pdf, signature()).expect("signed"));
    }
    let pdf = turned();
    let error = sign_error(sign(
        &pdf,
        signature().visible_at(1, 10.0, 10.0, f32::INFINITY, 20.0),
    ));
    assert!(error.contains("not a finite area"), "{error}");
    // A unit so small that the area's numbers in it are none.
    let pdf = handmade(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /UserUnit 1e-40 /Resources << >> >>",
    ]);
    let error = sign_error(sign(&pdf, signature().visible_at(1, 10.0, 10.0, 50.0, 20.0)));
    assert!(error.contains("too far from the page"), "{error}");
    // A box larger than numbers keep whole units in: the rectangle would be written wrongly.
    let pdf = handmade(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 1e20] /Resources << >> >>",
    ]);
    let error = sign_error(sign(&pdf, signature().visible_at(1, 10.0, 10.0, 50.0, 20.0)));
    assert!(error.contains("too large for a visible signature"), "{error}");
}

#[test]
fn tags_a_visible_signature_of_a_tagged_pdf() {
    let pdf = render(invoice().accessible());
    let output = Sign::new(pdf.clone(), signature().visible_at(1, 380.0, 40.0, 180.0, 50.0))
        .time(CREATED)
        .write()
        .expect("signed");
    verified(&output.pdf);
    qpdf_check(&output.pdf);
    let update = String::from_utf8_lossy(&output.pdf[pdf.len()..]).into_owned();
    // The widget with a description and its key in the parent tree, in a `Form` element.
    assert!(update.contains("/TU(Signature)/StructParent "), "{update}");
    assert!(update.contains("/Type/StructElem/S/Form/P "), "{update}");
    assert!(update.contains("/K<</Type/OBJR/Obj "), "{update}");
    assert!(update.contains("/ParentTreeNextKey "), "{update}");
    // An invisible signature stays out of the structure.
    let output = sign(&pdf, signature()).expect("signed");
    let update = String::from_utf8_lossy(&output[pdf.len()..]).into_owned();
    assert!(!update.contains("/S/Form") && !update.contains("/TU"), "{update}");

    // Two elements at the top and a parent tree of two leaves, without the next key: the element
    // goes under the root, its key after the last, in a leaf of its own.
    let tagged = |root: &str, tree: &str| {
        handmade(&[
            &format!("<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot {root} >>"),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> /StructParents 0 >>",
            "<< /Type /StructTreeRoot /K [5 0 R 6 0 R] /ParentTree 7 0 R >>",
            "<< /Type /StructElem /S /P /P 4 0 R /Pg 3 0 R /K 0 >>",
            "<< /Type /StructElem /S /P /P 4 0 R /Pg 3 0 R /K [1 << /Type /MCR /MCID 2 >>] >>",
            tree,
            "<< /Limits [0 0] /Nums [0 [5 0 R 6 0 R 6 0 R]] >>",
            "<< /Limits [3 5] /Nums [3 5 0 R 5 [6 0 R]] >>",
        ])
    };
    let pdf = tagged("4 0 R", "<< /Kids [8 0 R 9 0 R] >>");
    let signed = sign(&pdf, signature().visible_at(1, 10.0, 10.0, 50.0, 20.0)).expect("signed");
    verified(&signed);
    qpdf_check(&signed);
    let update = String::from_utf8_lossy(&signed[pdf.len()..]).into_owned();
    // The signature is 10, its widget 11, the element 12 and the new leaf 13.
    assert!(update.contains("<< /Kids[8 0 R 9 0 R 13 0 R]>>"), "{update}");
    assert!(update.contains("<</Limits[6 6]/Nums[6 12 0 R]>>"), "{update}");
    assert!(
        update.contains("/K[5 0 R 6 0 R 12 0 R]/ParentTree 7 0 R /ParentTreeNextKey 7>>"),
        "{update}"
    );
    assert!(
        update.contains("/S/Form/P 4 0 R/Pg 3 0 R/K<</Type/OBJR/Obj 11 0 R"),
        "{update}"
    );
    assert!(
        update.contains("/StructParents 0 /Annots[11 0 R]/Tabs/S>>"),
        "{update}"
    );
    assert!(update.contains("/TU(Signature)/StructParent 6/"), "{update}");

    // Keys out of order, and a root in the catalog with no element to add to: refused.
    let pdf = tagged("4 0 R", "<< /Nums [3 5 0 R 1 6 0 R] >>");
    let error = sign_error(sign(&pdf, signature().visible_at(1, 10.0, 10.0, 50.0, 20.0)));
    assert!(
        error.contains("parent tree of the PDF's structure cannot be read"),
        "{error}"
    );
    let pdf = tagged("<< /Type /StructTreeRoot /K [5 0 R 6 0 R] >>", "<< >>");
    let error = sign_error(sign(&pdf, signature().visible_at(1, 10.0, 10.0, 50.0, 20.0)));
    assert!(
        error.contains("no element to tag the visible signature in"),
        "{error}"
    );
}

#[test]
fn counts_the_pages_through_the_page_tree() {
    let page = |parent: u32| {
        format!("<< /Type /Page /Parent {parent} 0 R /MediaBox [0 0 200 200] /Resources << >> >>")
    };
    // Two nodes of two pages each: the third page is the first of the second node.
    let tree = |first: &str, second: &str, root: &str| {
        handmade(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            root,
            first,
            second,
            &page(3),
            &page(3),
            &page(4),
            &page(4),
        ])
    };
    let pdf = tree(
        "<< /Type /Pages /Parent 2 0 R /Kids [5 0 R 6 0 R] /Count 2 >>",
        "<< /Type /Pages /Parent 2 0 R /Kids [7 0 R 8 0 R] /Count 2 >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 4 >>",
    );
    let output = Sign::new(pdf.clone(), signature().visible_at(3, 10.0, 10.0, 50.0, 20.0))
        .time(CREATED)
        .write()
        .expect("signed");
    assert_eq!(output.pages, 4);
    let update = String::from_utf8_lossy(&output.pdf[pdf.len()..]).into_owned();
    assert!(update.contains("/P 7 0 R"), "{update}");
    verified(&output.pdf);

    for (pdf, expected) in [
        // A node that counts one page less than it has: readers would put page 3 elsewhere.
        (
            tree(
                "<< /Type /Pages /Parent 2 0 R /Kids [5 0 R 6 0 R] /Count 1 >>",
                "<< /Type /Pages /Parent 2 0 R /Kids [7 0 R 8 0 R] /Count 2 >>",
                "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 3 >>",
            ),
            "inconsistent",
        ),
        // A negative count, and one of more pages than there are.
        (
            tree(
                "<< /Type /Pages /Parent 2 0 R /Kids [5 0 R 6 0 R] /Count 2 >>",
                "<< /Type /Pages /Parent 2 0 R /Kids [7 0 R 8 0 R] /Count 2 >>",
                "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count -4 >>",
            ),
            "inconsistent",
        ),
        (
            tree(
                "<< /Type /Pages /Parent 2 0 R /Kids [5 0 R 6 0 R] /Count 2 >>",
                "<< /Type /Pages /Parent 2 0 R /Kids [7 0 R 8 0 R] /Count 2 >>",
                "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 4000000000 >>",
            ),
            "inconsistent",
        ),
        // A node that is its own kid, and pages under two nodes.
        (
            tree(
                "<< /Type /Pages /Parent 2 0 R /Kids [5 0 R 3 0 R] /Count 2 >>",
                "<< /Type /Pages /Parent 2 0 R /Kids [7 0 R 8 0 R] /Count 2 >>",
                "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 4 >>",
            ),
            "twice",
        ),
        (
            tree(
                "<< /Type /Pages /Parent 2 0 R /Kids [5 0 R 6 0 R] /Count 2 >>",
                "<< /Type /Pages /Parent 2 0 R /Kids [5 0 R 6 0 R] /Count 2 >>",
                "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 4 >>",
            ),
            "twice",
        ),
    ] {
        let error = sign_error(sign(&pdf, signature()));
        assert!(error.contains(expected), "{error}");
    }

    // A tree of 100 nodes, each the only kid of the one before.
    let mut objects = vec!["<< /Type /Catalog /Pages 2 0 R >>".to_owned()];
    for node in 2..102 {
        objects.push(format!("<< /Type /Pages /Kids [{} 0 R] /Count 1 >>", node + 1));
    }
    objects.push(page(101));
    let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
    let error = sign_error(sign(&handmade(&objects), signature()));
    assert!(error.contains("nested too deeply"), "{error}");
}

/// `pdf` with an incremental update that frees object `number`.
fn freed(pdf: &[u8], number: usize) -> Vec<u8> {
    let previous = {
        let text = String::from_utf8_lossy(pdf);
        let at = text.rfind("startxref").expect("startxref");
        text[at + 9..]
            .split_whitespace()
            .next()
            .expect("offset")
            .to_owned()
    };
    let mut out = pdf.to_vec();
    let xref = out.len();
    out.extend(
        format!(
            "xref\n{number} 1\n0000000000 00001 f \ntrailer\n<< /Size {} /Root 1 0 R /Prev {previous} >>\n\
             startxref\n{xref}\n%%EOF\n",
            number + 1
        )
        .as_bytes(),
    );
    out
}

#[test]
fn reads_objects_a_newer_update_freed_as_gone() {
    // The certification an update deleted no longer counts; one it kept does.
    let certifying = signature_dictionary(Some(1));
    let certified = handmade(&[
        "<< /Type /Catalog /Pages 2 0 R /Perms << /DocMDP 4 0 R >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> >>",
        &certifying,
    ]);
    let error = sign_error(sign(&certified, signature()));
    assert!(error.contains("allow no changes"), "{error}");
    let pdf = freed(&certified, 4);
    let signed = sign(&pdf, signature()).expect("signed");
    assert!(signed.starts_with(&pdf));
    verified(&signed);
}

#[test]
#[cfg(feature = "encrypt")]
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
        // The signature field is none to fill in.
        assert!(output.encrypted && !output.forms);
    }
}

#[test]
#[cfg(feature = "encrypt")]
fn respects_the_permissions_of_encrypted_pdfs() {
    use fagus::Permission;
    let sign_with = |pdf: &[u8], encryption: Encryption| {
        Sign::new(pdf.to_vec(), signature())
            .encryption(encryption)
            .time(CREATED)
            .write()
            .map(|output| output.pdf)
    };
    // Printing only: a new field needs the owner password, also of a PDF that opens without a
    // password.
    for user in ["öffnen", ""] {
        let pdf = render(
            invoice().encrypt(
                Encryption::new()
                    .user_password(user)
                    .owner_password("ändern")
                    .permissions([Permission::Print]),
            ),
        );
        let error = sign_error(sign_with(&pdf, Encryption::new().user_password(user)));
        assert!(error.contains("it needs its owner password"), "{error}");
        // Without a password, the PDF opens as a viewer opens it, if it can.
        let error = sign_error(sign(&pdf, signature()));
        let expected = if user.is_empty() {
            "it needs its owner password"
        } else {
            "its password was not given"
        };
        assert!(error.contains(expected), "{error}");
        // A wrong owner password beside the user password opens it as the user.
        let error = sign_error(sign_with(
            &pdf,
            Encryption::new().user_password(user).owner_password("falsch"),
        ));
        assert!(error.contains("it needs its owner password"), "{error}");
        let signed = sign_with(&pdf, Encryption::new().owner_password("ändern")).expect("signed");
        assert!(signed.starts_with(&pdf));
        // Both given, the owner's counts.
        sign_with(
            &pdf,
            Encryption::new().user_password(user).owner_password("ändern"),
        )
        .expect("signed");
    }
    // Changing the document and annotating it: the user may sign.
    let pdf = render(
        invoice().encrypt(
            Encryption::new()
                .user_password("öffnen")
                .owner_password("ändern")
                .permissions([Permission::Modify, Permission::Annotate]),
        ),
    );
    sign_with(&pdf, Encryption::new().user_password("öffnen")).expect("signed");
    // One that opens without a password is signed without one.
    let pdf = render(invoice().encrypt(Encryption::new().owner_password("ändern")));
    let signed = sign(&pdf, signature()).expect("signed");
    assert!(signed.starts_with(&pdf));
    verified(&signed);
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
