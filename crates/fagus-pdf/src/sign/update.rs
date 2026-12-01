//! The incremental updates that carry a signature: a signature field on the first page (or an
//! empty field of the PDF signed in), the signature dictionary with room for the signature, and
//! a cross-reference section of the same kind as the file's own (a table, or a stream for files
//! with object streams), appended to the finished PDF (ISO 32000-1, §7.5.6); and the update that
//! adds the validation data of long-term signatures (the document security store, ETSI EN
//! 319 142-1, §5.4). Nothing of the file before an update changes, so the signature covers every
//! byte the reader sees except its own value.
//!
//! In an encrypted PDF, the update's strings and streams are encrypted with the file's key, as
//! the objects before them are, except the signature itself (ISO 32000-2, §7.6.2).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io::Read as _;
use std::ops::Range;
use std::rc::Rc;

use fagus_dom::budget;

use crate::encrypt::{self, Encryptor};
use crate::parse;

/// What an update signs with.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A signature (`/Sig`, `ETSI.CAdES.detached`).
    Signature,
    /// A document timestamp (`/DocTimeStamp`, `ETSI.RFC3161`), for `PAdES` B-LTA.
    Timestamp,
}

/// The entries of the signature dictionary besides the signature itself, as PDF text.
pub(crate) struct Fields {
    pub(crate) kind: Kind,
    /// `/M`, `/Name`, `/Reason`, `/Location`, `/ContactInfo`, already written as PDF, with
    /// their strings not encrypted.
    pub(crate) entries: String,
    /// The permissions of a certification signature (`DocMDP`, 1 to 3).
    pub(crate) certify: Option<u8>,
    /// Whether to sign in the PDF's first empty signature field, a visible one, instead of a
    /// new invisible field.
    pub(crate) in_field: bool,
    /// An area of a page for a new visible field, when the PDF has no field made for the
    /// signature: the PDF was not rendered with it.
    pub(crate) area: Option<Area>,
    /// Whether the PDF was made elsewhere, so that a certification forbidding changes is
    /// respected rather than signed over.
    pub(crate) existing: bool,
}

/// An area of a page in points from its top left corner, as the page shows: rotated as it is
/// rotated, and in points of 1/72 inch whatever its user unit.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Area {
    /// The page, from 1.
    pub(crate) page: usize,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

/// The PDF with the update appended and room for the signature.
pub(crate) struct Prepared {
    pub(crate) pdf: Vec<u8>,
    /// The memory of `pdf`, charged to the budget while it lives.
    pub(crate) held: budget::Held,
    /// The hexadecimal string that will hold the signature, from `<` to `>`.
    pub(crate) contents: Range<usize>,
}

impl Prepared {
    /// The bytes the signature covers: everything but the hexadecimal string.
    pub(crate) fn signed_ranges(&self) -> [&[u8]; 2] {
        [&self.pdf[..self.contents.start], &self.pdf[self.contents.end..]]
    }

    /// Writes the signature (DER) into its room; `false` if it does not fit.
    pub(crate) fn fill(&mut self, signature: &[u8]) -> bool {
        let room = self.contents.len() - 2;
        if signature.len() * 2 > room {
            return false;
        }
        let mut hex = String::with_capacity(room);
        for byte in signature {
            write!(hex, "{byte:02x}").expect("written to a string");
        }
        hex.extend(std::iter::repeat_n('0', room - hex.len()));
        self.pdf[self.contents.start + 1..self.contents.end - 1].copy_from_slice(hex.as_bytes());
        true
    }
}

/// Width of each number of the byte range placeholder.
const RANGE_DIGITS: usize = 10;

/// Whether the form of `file` has fields to fill in, signature fields aside.
pub(crate) fn has_fields_to_fill(file: &File<'_>) -> Result<bool, String> {
    let form = file.form(&file.catalog()?)?;
    Ok(file
        .fields(&form.fields)?
        .iter()
        .any(|field| field.kind.as_deref().is_some_and(|kind| kind != "/Sig")))
}

/// The number of pages of `file`, through its page tree (see [`File::pages`]).
pub(crate) fn page_count(file: &File<'_>) -> Result<usize, String> {
    Ok(file.pages(&file.catalog()?, None)?.0)
}

/// An update being made: the objects that change and the new ones, by number.
struct Revision<'f, 'a> {
    file: &'f File<'a>,
    objects: BTreeMap<u32, Vec<u8>>,
    next: u32,
}

impl Revision<'_, '_> {
    /// A new object number.
    fn reserve(&mut self) -> u32 {
        self.next += 1;
        self.next - 1
    }

    /// Sets an object to `body`, whose strings are written as they are to be read: encrypted
    /// here for an encrypted PDF. Strings of the PDF that `body` keeps are encrypted already
    /// unless the object comes from an object stream, whose strings are not.
    fn set(
        &mut self,
        number: u32,
        body: &str,
        fresh: bool,
        encryptor: &mut Option<&mut Encryptor>,
    ) -> Result<(), String> {
        let bytes = match encryptor {
            Some(encryptor) if fresh || self.file.compressed(number) => encryptor
                .encrypt_strings(body.as_bytes())
                .ok_or("the update could not be encrypted")?,
            _ => body.as_bytes().to_vec(),
        };
        self.objects.insert(number, bytes);
        Ok(())
    }

    /// Sets an object to a new stream of `dictionary` (without its length) and `data`.
    fn set_stream(
        &mut self,
        number: u32,
        dictionary: &str,
        data: &[u8],
        encryptor: &mut Option<&mut Encryptor>,
    ) -> Result<(), String> {
        let (dictionary, data) = match encryptor {
            Some(encryptor) => (
                String::from_utf8(
                    encryptor
                        .encrypt_strings(dictionary.as_bytes())
                        .ok_or("the update could not be encrypted")?,
                )
                .map_err(|_| "the update could not be encrypted")?,
                encryptor
                    .encrypt(data)
                    .ok_or("the update could not be encrypted")?,
            ),
            None => (dictionary.to_owned(), data.to_vec()),
        };
        self.objects
            .insert(number, crate::update::stream(&dictionary, &data));
        Ok(())
    }

    /// The file with the update appended, and where each of its objects starts.
    fn write(mut self) -> Result<Written, String> {
        let file = self.file;
        // The file is copied: one more of it must fit into the memory budget.
        budget::ensure_room(budget::Kind::Resources, file.pdf.len() as u64);
        let mut out = file.pdf.to_vec();
        if !matches!(out.last(), Some(b'\n' | b'\r')) {
            out.push(b'\n');
        }
        let mut offsets: BTreeMap<u32, usize> = BTreeMap::new();
        for (number, body) in &self.objects {
            offsets.insert(*number, out.len());
            writeln!(TextOut(&mut out), "{number} 0 obj").map_err(|_| "write")?;
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }
        let mut trailer = String::new();
        for key in ["/Root", "/Info", "/ID", "/Encrypt"] {
            if let Some(value) = parse::entry(&file.trailer, key) {
                write!(trailer, "{key} {}", value.trim()).map_err(|_| "write")?;
            }
        }
        write!(trailer, "/Prev {}", file.start).map_err(|_| "write")?;
        let xref = out.len();
        let mut written = offsets.clone();
        if file.stream {
            // The cross-reference stream lists itself too; it is not encrypted.
            let number = self.reserve();
            written.insert(number, xref);
            let width = (1..8)
                .find(|bytes| {
                    written
                        .values()
                        .all(|&offset| (offset as u64) < 1_u64 << (8 * bytes))
                })
                .unwrap_or(8);
            let mut index = String::new();
            let mut table = Vec::new();
            for (object, offset) in &written {
                write!(index, "{object} 1 ").map_err(|_| "write")?;
                table.push(1);
                table.extend_from_slice(&(*offset as u64).to_be_bytes()[8 - width..]);
                table.extend_from_slice(&[0, 0]);
            }
            write!(
                TextOut(&mut out),
                "{number} 0 obj\n<</Type/XRef/Size {}/W[1 {width} 2]/Index[{}]{trailer}/Length {}>>\nstream\n",
                self.next,
                index.trim_end(),
                table.len()
            )
            .map_err(|_| "write")?;
            out.extend_from_slice(&table);
            out.extend_from_slice(b"\nendstream\nendobj\n");
        } else {
            out.extend_from_slice(b"xref\n");
            // Subsections of consecutive numbers.
            let numbers: Vec<u32> = written.keys().copied().collect();
            let mut start = 0;
            while start < numbers.len() {
                let mut end = start + 1;
                while end < numbers.len() && numbers[end] == numbers[end - 1] + 1 {
                    end += 1;
                }
                writeln!(TextOut(&mut out), "{} {}", numbers[start], end - start).map_err(|_| "write")?;
                for number in &numbers[start..end] {
                    write!(TextOut(&mut out), "{:010} 00000 n\r\n", written[number]).map_err(|_| "write")?;
                }
                start = end;
            }
            write!(TextOut(&mut out), "trailer\n<</Size {}{trailer}>>\n", self.next).map_err(|_| "write")?;
        }
        write!(TextOut(&mut out), "startxref\n{xref}\n%%EOF\n").map_err(|_| "write")?;
        // The copy counts against the budget while it lives.
        let held = budget::hold(budget::Kind::Resources, out.len() as u64);
        Ok(Written {
            pdf: out,
            offsets,
            held,
        })
    }
}

/// The file with an update appended, where each object of the update starts, and the memory of
/// the file, charged to the budget while it lives.
struct Written {
    pdf: Vec<u8>,
    offsets: BTreeMap<u32, usize>,
    held: budget::Held,
}

/// Reads `pdf` for an update, with the file key of an encrypted one, within `allowance`.
pub(crate) fn open<'a>(
    pdf: &'a [u8],
    encryptor: Option<&Encryptor>,
    allowance: &Allowance,
) -> Result<File<'a>, String> {
    let mut file =
        File::read_within(pdf, allowance).ok_or("the PDF's cross-reference sections could not be read")?;
    if file.encryption()?.is_some() {
        let encryptor = encryptor.ok_or("the PDF is encrypted, and its password was not given")?;
        file.key = Some(*encryptor.key());
    }
    Ok(file)
}

/// Appends the signature's update to `file`, with room for a signature of `room` bytes.
pub(crate) fn prepare(
    file: &File<'_>,
    fields: &Fields,
    room: usize,
    mut encryptor: Option<&mut Encryptor>,
) -> Result<Prepared, String> {
    let pdf = file.pdf;
    let root = file.root()?;
    let catalog = file.dictionary(root)?.to_string();
    let mut revision = Revision {
        file,
        objects: BTreeMap::new(),
        next: file.size,
    };
    let signature = revision.reserve();
    let signature_reference = format!("{signature} 0 R");

    // The form of the catalog, which gets one if it has none, and its fields.
    let mut catalog_entries: Vec<(&str, String)> = Vec::new();
    let Form {
        number: form_number,
        dictionary: form,
        fields_number,
        fields: field_array,
    } = file.form(&catalog)?;
    let existing = file.fields(&field_array)?;
    if fields.certify.is_some() && existing.iter().any(|field| field.signature && field.signed) {
        return Err("a certification signature must be the first signature of the PDF".to_owned());
    }
    if fields.certify.is_some() && file.certification(&catalog)?.is_some() {
        return Err("the PDF is certified already".to_owned());
    }
    if fields.existing
        && let Some(reason) = locked(file, &catalog, &existing)?
    {
        return Err(reason);
    }

    let mut new_field_array = None;
    if fields.in_field {
        // An empty signature field of the PDF: it gets the signature as its value.
        let field = existing
            .iter()
            .find(|field| field.signature && !field.signed)
            .ok_or("the PDF has no empty signature field")?;
        let body = file.dictionary(field.number)?;
        revision.set(
            field.number,
            &set_entry(&body, "/V", &signature_reference),
            false,
            &mut encryptor,
        )?;
    } else {
        // A new field: invisible on the first page, a widget of no size, or visible in an area
        // of a page. Either is printed (as PDF/A requires of annotations) and locked, with an
        // empty appearance (which PDF/A-1 requires of every field).
        let (first_page, page, rect) = match fields.area {
            None => {
                let page = file.pages(&catalog, Some(0))?.1.ok_or("the PDF has no pages")?;
                (page.number, page.dictionary, [0.0; 4])
            }
            Some(area) => {
                let not_on_a_page = || {
                    format!(
                        "the area of the signature is not on a page of the PDF (page {})",
                        area.page
                    )
                };
                let index = area.page.checked_sub(1).ok_or_else(not_on_a_page)?;
                let page = file.pages(&catalog, Some(index))?.1.ok_or_else(not_on_a_page)?;
                let rect = page.rect(area)?;
                (page.number, page.dictionary, rect)
            }
        };
        let widget = revision.reserve();
        let widget_reference = format!("{widget} 0 R");
        let mut changed_page = match parse::entry(&page, "/Annots").map(str::trim) {
            None => set_entry(&page, "/Annots", &format!("[{widget_reference}]")),
            Some(annotations) if annotations.starts_with('[') => {
                set_entry(&page, "/Annots", &append(annotations, &widget_reference)?)
            }
            Some(annotations) => {
                let number = reference(annotations).ok_or("the page's annotations cannot be read")?;
                let array = file.body(number)?;
                revision.set(
                    number,
                    &append(array.trim(), &widget_reference)?,
                    false,
                    &mut encryptor,
                )?;
                page.clone()
            }
        };
        // A visible field of a tagged PDF is tagged (as PDF/UA requires, ISO 14289-1, 7.18):
        // in a `Form` structure element, with a description for readers who do not see it.
        let mut tagged = String::new();
        if fields.area.is_some() && parse::entry(&catalog, "/StructTreeRoot").is_some() {
            let key = tag(
                &mut revision,
                &catalog,
                first_page,
                widget,
                &mut catalog_entries,
                &mut encryptor,
            )?;
            // The order of the annotations is that of the structure (ISO 14289-1, 7.18.3).
            if parse::entry(&page, "/Tabs").is_none() {
                changed_page = set_entry(&changed_page, "/Tabs", "/S");
            }
            tagged = format!("/TU(Signature)/StructParent {key}");
        }
        if changed_page != page {
            revision.set(first_page, &changed_page, false, &mut encryptor)?;
        }
        // A name no field at the top of the form has.
        let names: std::collections::HashSet<&str> = existing
            .iter()
            .filter(|field| field.top)
            .map(|field| field.name.as_str())
            .collect();
        let name = (1..=u32::try_from(names.len()).unwrap_or(u32::MAX).saturating_add(1))
            .find(|n| !names.contains(&format!("Signature{n}").as_str()))
            .unwrap_or(1);
        // A document timestamp's field has no appearance where none is needed (PDF/A-2 and
        // later exempt annotations of no size): validators take a new appearance after a
        // certification that allows no changes for a change of the form.
        let appearance =
            (fields.kind == Kind::Signature || pdf.starts_with(b"%PDF-1.4") || pdf.starts_with(b"%PDF-1.3"))
                .then(|| revision.reserve());
        let [left, bottom, right, top] = rect.map(crate::update::number);
        revision.set(
            widget,
            &format!(
                "<</Type/Annot/Subtype/Widget/FT/Sig/T(Signature{name})/V {signature_reference}\
                     /F 132/Rect[{left} {bottom} {right} {top}]/P {first_page} 0 R{tagged}{}>>",
                appearance.map_or_else(String::new, |appearance| format!("/AP<</N {appearance} 0 R>>"))
            ),
            true,
            &mut encryptor,
        )?;
        if let Some(appearance) = appearance {
            let width = crate::update::number(rect[2] - rect[0]);
            let height = crate::update::number(rect[3] - rect[1]);
            revision.set_stream(
                appearance,
                &format!("<</Type/XObject/Subtype/Form/BBox[0 0 {width} {height}]/Resources<<>>>>"),
                b"",
                &mut encryptor,
            )?;
        }
        new_field_array = Some(append(&field_array, &widget_reference)?);
    }

    // The form, with the new field and the flags of a signed PDF.
    let mut form = set_entry(&form, "/SigFlags", "3");
    if let Some(array) = new_field_array {
        match fields_number {
            Some(number) => revision.set(number, &array, false, &mut encryptor)?,
            None => form = set_entry(&form, "/Fields", &array),
        }
    }
    match form_number {
        Some(number) => revision.set(number, &form, false, &mut encryptor)?,
        None => catalog_entries.push(("/AcroForm", form)),
    }
    // PDF 1.7 knows the signatures of `PAdES` (`ETSI.CAdES.detached`) through an extension.
    if pdf.starts_with(b"%PDF-1.7") {
        let extension = "<</BaseVersion/1.7/ExtensionLevel 2>>";
        match parse::entry(&catalog, "/Extensions").map(str::trim) {
            None => catalog_entries.push(("/Extensions", format!("<</ESIC{extension}>>"))),
            Some(extensions) if extensions.starts_with("<<") && !extensions.contains("/ESIC") => {
                catalog_entries.push(("/Extensions", set_entry(extensions, "/ESIC", extension)));
            }
            Some(_) => {}
        }
    }
    if fields.certify.is_some() {
        let perms = match parse::entry(&catalog, "/Perms").map(str::trim) {
            Some(perms) if perms.starts_with("<<") => set_entry(perms, "/DocMDP", &signature_reference),
            Some(_) => return Err("the permissions of the PDF cannot be read".to_owned()),
            None => format!("<</DocMDP {signature_reference}>>"),
        };
        catalog_entries.push(("/Perms", perms));
    }
    if !catalog_entries.is_empty() {
        let mut changed = catalog.clone();
        for (key, value) in &catalog_entries {
            changed = set_entry(&changed, key, value);
        }
        revision.set(root, &changed, false, &mut encryptor)?;
    }

    // The signature dictionary: its strings encrypted, the signature itself not.
    let (kind, sub_filter) = match fields.kind {
        Kind::Signature => ("/Sig", "/ETSI.CAdES.detached"),
        Kind::Timestamp => ("/DocTimeStamp", "/ETSI.RFC3161"),
    };
    let mut entries = fields.entries.clone();
    if let Some(permissions) = fields.certify {
        write!(
            entries,
            "/Reference[<</Type/SigRef/TransformMethod/DocMDP\
             /TransformParams<</Type/TransformParams/P {permissions}/V/1.2>>>>]"
        )
        .map_err(|_| "write")?;
    }
    let entries = match &mut encryptor {
        Some(encryptor) => String::from_utf8(
            encryptor
                .encrypt_strings(entries.as_bytes())
                .ok_or("the update could not be encrypted")?,
        )
        .map_err(|_| "the update could not be encrypted")?,
        None => entries,
    };
    let placeholder = format!("[0 {0:>RANGE_DIGITS$} {0:>RANGE_DIGITS$} {0:>RANGE_DIGITS$}]", "");
    let body = format!(
        "<</Type{kind}/Filter/Adobe.PPKLite/SubFilter{sub_filter}{entries}/ByteRange{placeholder}\
         /Contents<{}>>>",
        "0".repeat(room * 2)
    );
    let at = body.rfind("/Contents<").ok_or("contents")? + "/Contents".len();
    revision.objects.insert(signature, body.into_bytes());

    let Written {
        pdf: mut out,
        offsets,
        held,
    } = revision.write()?;
    let start = offsets[&signature] + format!("{signature} 0 obj\n").len() + at;
    let contents = start..start + room * 2 + 2;
    let range = format!(
        "[0 {:>RANGE_DIGITS$} {:>RANGE_DIGITS$} {:>RANGE_DIGITS$}]",
        contents.start,
        contents.end,
        out.len() - contents.end
    );
    if range.len() != placeholder.len() {
        return Err("the PDF is too large to be signed".to_owned());
    }
    let at = parse::rfind(&out[..contents.start], placeholder.as_bytes()).ok_or("byte range")?;
    out[at..at + range.len()].copy_from_slice(range.as_bytes());
    Ok(Prepared {
        pdf: out,
        held,
        contents,
    })
}

/// How deeply the number tree of the structure's parents is walked to its last key.
const MAX_TREE_DEPTH: usize = 32;

/// Tags the widget `widget` on page `page` in the structure tree of the PDF of `catalog`: a new
/// `Form` element at the end of the document, under its element at the top (the root itself if
/// it has several), with the widget as its object, and an entry for it in the tree of the
/// structure's parents. Returns its key there, the widget's `/StructParent`. Objects of the
/// catalog go into `catalog_entries`; a structure tree whose elements, parent tree or keys cannot
/// be read refuses the visible signature rather than make the PDF's tags wrong.
fn tag(
    revision: &mut Revision<'_, '_>,
    catalog: &str,
    page: u32,
    widget: u32,
    catalog_entries: &mut Vec<(&str, String)>,
    encryptor: &mut Option<&mut Encryptor>,
) -> Result<u32, String> {
    let file = revision.file;
    let unreadable =
        || "the structure tree of the PDF cannot be read to tag the visible signature".to_owned();
    let value = parse::entry(catalog, "/StructTreeRoot").ok_or_else(unreadable)?;
    let root_number = reference(value.trim());
    let mut root = file
        .resolve(value)?
        .filter(|root| root.starts_with("<<"))
        .ok_or_else(unreadable)?
        .to_string();
    // The element to add to: the one element at the top, else the root.
    let top = match parse::entry(&root, "/K") {
        Some(kids) => {
            let resolved = file.resolve(kids)?.unwrap_or_default();
            let kids = if resolved.starts_with('[') {
                elements(&resolved).ok_or_else(unreadable)?
            } else {
                vec![kids.trim()]
            };
            match kids[..] {
                [only] => reference(only).filter(|&number| {
                    Some(number) != root_number
                        && file
                            .dictionary(number)
                            .is_ok_and(|element| parse::entry(&element, "/S").is_some())
                }),
                _ => None,
            }
        }
        None => None,
    };
    let parent = top.or(root_number).ok_or_else(|| {
        "the structure tree of the PDF has no element to tag the visible signature in".to_owned()
    })?;
    let element = revision.reserve();
    let element_reference = format!("{element} 0 R");

    // The key of the widget in the tree of parents: after every key it has.
    let next = parse::entry(&root, "/ParentTreeNextKey")
        .map(|next| next.trim().parse::<u32>().map_err(|_| unreadable()))
        .transpose()?;
    let tree_value = parse::entry(&root, "/ParentTree");
    let tree_number = tree_value.and_then(|value| reference(value.trim()));
    let tree = match tree_value {
        Some(value) => Some(
            file.resolve(value)?
                .filter(|tree| tree.starts_with("<<"))
                .ok_or_else(unreadable)?,
        ),
        None => None,
    };
    let last = match &tree {
        Some(tree) => last_key(file, tree, 0)?,
        None => None,
    };
    let key = last
        .map(|last| last.checked_add(1).ok_or_else(unreadable))
        .transpose()?
        .max(next)
        .unwrap_or(0);
    let pair = format!("{key} {element_reference}");
    let tree = match tree {
        None => format!("<</Nums[{pair}]>>"),
        Some(tree) => match (parse::entry(&tree, "/Nums"), parse::entry(&tree, "/Kids")) {
            (Some(nums), _) => match reference(nums.trim()) {
                Some(number) => {
                    let array = file.resolve(nums)?.ok_or_else(unreadable)?;
                    revision.set(number, &append(array.trim(), &pair)?, false, encryptor)?;
                    tree.to_string()
                }
                None => set_entry(&tree, "/Nums", &append(nums.trim(), &pair)?),
            },
            (None, Some(kids)) => {
                let leaf = revision.reserve();
                revision.set(
                    leaf,
                    &format!("<</Limits[{key} {key}]/Nums[{pair}]>>"),
                    true,
                    encryptor,
                )?;
                let leaf = format!("{leaf} 0 R");
                match reference(kids.trim()) {
                    Some(number) => {
                        let array = file.resolve(kids)?.ok_or_else(unreadable)?;
                        revision.set(number, &append(array.trim(), &leaf)?, false, encryptor)?;
                        tree.to_string()
                    }
                    None => set_entry(&tree, "/Kids", &append(kids.trim(), &leaf)?),
                }
            }
            (None, None) => set_entry(&tree, "/Nums", &format!("[{pair}]")),
        },
    };
    match (tree_number, tree_value) {
        (Some(number), _) => revision.set(number, &tree, false, encryptor)?,
        (None, Some(_)) => root = set_entry(&root, "/ParentTree", &tree),
        (None, None) => {
            let number = revision.reserve();
            revision.set(number, &tree, true, encryptor)?;
            root = set_entry(&root, "/ParentTree", &format!("{number} 0 R"));
        }
    }
    root = set_entry(
        &root,
        "/ParentTreeNextKey",
        &key.checked_add(1).ok_or_else(unreadable)?.to_string(),
    );

    // The element, the last kid of its parent.
    revision.set(
        element,
        &format!(
            "<</Type/StructElem/S/Form/P {parent} 0 R/Pg {page} 0 R\
             /K<</Type/OBJR/Obj {widget} 0 R/Pg {page} 0 R>>>>"
        ),
        true,
        encryptor,
    )?;
    let add = |dictionary: &str, revision: &mut Revision<'_, '_>, encryptor: &mut Option<&mut Encryptor>| {
        let kids = match parse::entry(dictionary, "/K").map(str::trim) {
            None => element_reference.clone(),
            Some(kids) if kids.starts_with('[') => append(kids, &element_reference)?,
            Some(kids) => match reference(kids) {
                // An array of its own is changed where it is.
                Some(number) if file.resolve(kids)?.is_some_and(|kids| kids.starts_with('[')) => {
                    let array = file.body(number)?;
                    revision.set(
                        number,
                        &append(array.trim(), &element_reference)?,
                        false,
                        encryptor,
                    )?;
                    return Ok::<_, String>(dictionary.to_owned());
                }
                _ => format!("[{kids} {element_reference}]"),
            },
        };
        Ok(set_entry(dictionary, "/K", &kids))
    };
    if Some(parent) == root_number && top.is_none() {
        root = add(&root, revision, encryptor)?;
    } else {
        let dictionary = file.dictionary(parent)?.to_string();
        let changed = add(&dictionary, revision, encryptor)?;
        if changed != dictionary {
            revision.set(parent, &changed, false, encryptor)?;
        }
    }
    match root_number {
        Some(number) => revision.set(number, &root, false, encryptor)?,
        None => catalog_entries.push(("/StructTreeRoot", root)),
    }
    Ok(key)
}

/// The last key of the number tree `node` (`/Nums`, or `/Kids` whose last has it), if it has
/// any, at `depth`.
fn last_key(file: &File<'_>, node: &str, depth: usize) -> Result<Option<u32>, String> {
    let unreadable = || "the parent tree of the PDF's structure cannot be read".to_owned();
    if depth > MAX_TREE_DEPTH {
        return Err(unreadable());
    }
    budget::check_time();
    if let Some(nums) = parse::entry(node, "/Nums") {
        let nums = file.resolve(nums)?.unwrap_or_else(|| Rc::from("[]"));
        let elements = elements(&nums).ok_or_else(unreadable)?;
        if elements.len() % 2 != 0 {
            return Err(unreadable());
        }
        // The keys in their order, as a number tree has them.
        let mut last = None;
        for pair in elements.chunks(2) {
            let key = pair[0].parse::<u32>().map_err(|_| unreadable())?;
            if last.is_some_and(|last| key <= last) {
                return Err(unreadable());
            }
            last = Some(key);
        }
        return Ok(last);
    }
    let Some(kids) = parse::entry(node, "/Kids") else {
        return Ok(None);
    };
    let kids = file.resolve(kids)?.unwrap_or_else(|| Rc::from("[]"));
    let kids = references(&kids).ok_or_else(unreadable)?;
    let Some(&kid) = kids.last() else {
        return Ok(None);
    };
    last_key(file, &file.dictionary(kid)?, depth + 1)
}

/// The values of an array (`[…]`), each as its text: numbers, names, strings, arrays,
/// dictionaries and references (`N G R`); `None` if it is not an array.
fn elements(array: &str) -> Option<Vec<&str>> {
    let inner = array.trim().strip_prefix('[')?.strip_suffix(']')?;
    let bytes = inner.as_bytes();
    let delimiter = |byte: u8| b" \t\r\n\x0c\0()<>[]{}/%".contains(&byte);
    let mut tokens: Vec<(usize, usize)> = Vec::new();
    let mut at = parse::skip_whitespace(bytes, 0);
    while at < bytes.len() {
        let end = match bytes[at] {
            b'<' if bytes.get(at + 1) == Some(&b'<') => parse::dictionary_end(bytes, at)?,
            b'<' => at + parse::find(&bytes[at..], b">")? + 1,
            b'(' => parse::string_end(bytes, at)? + 1,
            b'[' => {
                // The end of a nested array, past the strings and dictionaries in it.
                let mut depth = 0_usize;
                let mut position = at;
                loop {
                    match *bytes.get(position)? {
                        b'(' => position = parse::string_end(bytes, position)?,
                        b'<' if bytes.get(position + 1) == Some(&b'<') => {
                            position = parse::dictionary_end(bytes, position)? - 1;
                        }
                        b'<' => position += parse::find(&bytes[position..], b">")?,
                        b'[' => depth += 1,
                        b']' => {
                            depth -= 1;
                            if depth == 0 {
                                break position + 1;
                            }
                        }
                        _ => {}
                    }
                    position += 1;
                }
            }
            b'/' => {
                at + 1
                    + bytes[at + 1..]
                        .iter()
                        .position(|&byte| delimiter(byte))
                        .unwrap_or(bytes.len() - at - 1)
            }
            byte if delimiter(byte) => return None,
            _ => {
                at + bytes[at..]
                    .iter()
                    .position(|&byte| delimiter(byte))
                    .unwrap_or(bytes.len() - at)
            }
        };
        tokens.push((at, end));
        at = parse::skip_whitespace(bytes, end);
    }
    // `N G R` is one value.
    let mut elements = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let text = |index: usize| tokens.get(index).map(|&(start, end)| &inner[start..end]);
        let integer =
            |index: usize| text(index).is_some_and(|text| text.bytes().all(|byte| byte.is_ascii_digit()));
        if integer(index) && integer(index + 1) && text(index + 2) == Some("R") {
            elements.push(&inner[tokens[index].0..tokens[index + 2].1]);
            index += 3;
        } else {
            elements.push(text(index)?);
            index += 1;
        }
    }
    Some(elements)
}

/// The validation data of long-term signatures: certificates, OCSP responses and CRLs, each DER.
#[derive(Default)]
pub(crate) struct Validation {
    pub(crate) certificates: Vec<Vec<u8>>,
    pub(crate) ocsp_responses: Vec<Vec<u8>>,
    pub(crate) crls: Vec<Vec<u8>>,
}

/// Appends an update that adds `validation` to the document security store (`/DSS`) of the
/// catalog, which gets one if it has none.
pub(crate) fn add_validation(
    pdf: &[u8],
    validation: &Validation,
    mut encryptor: Option<&mut Encryptor>,
    allowance: &Allowance,
) -> Result<(Vec<u8>, budget::Held), String> {
    let file = open(pdf, encryptor.as_deref(), allowance)?;
    let root = file.root()?;
    let catalog = file.dictionary(root)?.to_string();
    let mut revision = Revision {
        file: &file,
        objects: BTreeMap::new(),
        next: file.size,
    };
    let (store_number, mut store) = match parse::entry(&catalog, "/DSS").map(str::trim) {
        None => (None, "<<>>".to_owned()),
        Some(store) if store.starts_with("<<") => (None, store.to_owned()),
        Some(store) => {
            let number = reference(store).ok_or("the PDF's document security store cannot be read")?;
            (Some(number), file.dictionary(number)?.to_string())
        }
    };
    for (key, items) in [
        ("/Certs", &validation.certificates),
        ("/OCSPs", &validation.ocsp_responses),
        ("/CRLs", &validation.crls),
    ] {
        if items.is_empty() {
            continue;
        }
        let mut array = match parse::entry(&store, key).map(str::trim) {
            None => "[]".to_owned(),
            Some(array) if array.starts_with('[') => array.to_owned(),
            Some(array) => {
                let number = reference(array).ok_or("the PDF's document security store cannot be read")?;
                file.body(number)?.trim().to_owned()
            }
        };
        for item in items {
            let number = revision.reserve();
            let compressed = deflate(item);
            revision.set_stream(number, "<</Filter/FlateDecode>>", &compressed, &mut encryptor)?;
            array = append(&array, &format!("{number} 0 R"))?;
        }
        store = set_entry(&store, key, &array);
    }
    let mut changed = catalog.clone();
    if let Some(number) = store_number {
        revision.set(number, &store, false, &mut encryptor)?;
    } else {
        let number = revision.reserve();
        revision.set(number, &store, true, &mut encryptor)?;
        changed = set_entry(&changed, "/DSS", &format!("{number} 0 R"));
    }
    // PDF 1.7 knows the document security store and document timestamps through the fifth
    // level of ETSI's extension (the second, of the signature, knows only the signature).
    if pdf.starts_with(b"%PDF-1.7")
        && let Some(extensions) = parse::entry(&changed, "/Extensions").map(str::trim)
        && extensions.starts_with("<<")
    {
        let extensions = set_entry(extensions, "/ESIC", "<</BaseVersion/1.7/ExtensionLevel 5>>");
        changed = set_entry(&changed, "/Extensions", &extensions);
    }
    if changed != catalog {
        revision.set(root, &changed, false, &mut encryptor)?;
    }
    let written = revision.write()?;
    Ok((written.pdf, written.held))
}

/// Data compressed with Flate.
fn deflate(data: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(data).expect("written to memory");
    encoder.finish().expect("written to memory")
}

/// Writes formatted text into a byte buffer.
struct TextOut<'a>(&'a mut Vec<u8>);

impl std::fmt::Write for TextOut<'_> {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.0.extend_from_slice(text.as_bytes());
        Ok(())
    }
}

/// Why the PDF allows no more signatures, if it does not: it is certified to allow no changes
/// (`/Perms/DocMDP` with `/P 1`), or a signature locks it (PDF 2.0: `/P 1` in the `/Lock` of a
/// signed field or in the `FieldMDP` reference of its signature). A certification or a lock that
/// cannot be read refuses as well.
fn locked(file: &File<'_>, catalog: &str, fields: &[FormField]) -> Result<Option<String>, String> {
    if let Some(signature) = file.certification(catalog)? {
        // A certification signature names what it allows in its `DocMDP` reference.
        let permissions =
            permissions(file, &signature, "/DocMDP")?.ok_or("the certification of the PDF cannot be read")?;
        if permissions == 1 {
            return Ok(Some(
                "the PDF is certified to allow no changes, so it cannot be signed again".to_owned(),
            ));
        }
    }
    let locks = "a signature of the PDF locks it against changes, so it cannot be signed again";
    // Each signature once, however many fields share it (as kids inherit it).
    let mut seen = std::collections::HashSet::new();
    for field in fields.iter().filter(|field| field.signature && field.signed) {
        budget::check_time();
        match field
            .lock
            .as_deref()
            .map(|lock| file.resolve(lock))
            .transpose()?
            .flatten()
        {
            Some(lock) if !lock.starts_with("<<") => {
                return Err("the lock of a signature field of the PDF cannot be read".to_owned());
            }
            Some(lock) if permission(&lock)? == Some(1) => return Ok(Some(locks.to_owned())),
            _ => {}
        }
        let signature = match &field.value {
            Some(value) if reference(value.trim()).is_some() => file.resolve(value)?,
            value => value.clone(),
        };
        let Some(signature) = signature else {
            continue;
        };
        if !seen.insert(Rc::as_ptr(&signature).cast::<u8>()) {
            continue;
        }
        if !signature.starts_with("<<") {
            return Err("a signature of the PDF cannot be read".to_owned());
        }
        if permissions(file, &signature, "/FieldMDP")? == Some(1) {
            return Ok(Some(locks.to_owned()));
        }
    }
    Ok(None)
}

/// The fewest changes the references of `signature` (`/Reference`, signature reference
/// dictionaries) with the transform method `method` (`/DocMDP`, `/FieldMDP`) allow, as their
/// `/P`: `None` if it has none; 2 for one without `/P`, if `method` is `/DocMDP`.
fn permissions(file: &File<'_>, signature: &str, method: &str) -> Result<Option<u8>, String> {
    let unreadable = || "the signature references of the PDF cannot be read".to_owned();
    let Some(references) = parse::entry(signature, "/Reference") else {
        return Ok(None);
    };
    let Some(references) = file.resolve(references)? else {
        return Ok(None);
    };
    let mut fewest = None;
    for item in items(&references).ok_or_else(unreadable)? {
        budget::check_time();
        let Some(reference) = file.resolve(item)? else {
            continue;
        };
        if parse::entry(&reference, "/TransformMethod").map(str::trim) != Some(method) {
            continue;
        }
        let parameters = match parse::entry(&reference, "/TransformParams") {
            Some(parameters) => file.resolve(parameters)?.unwrap_or_else(|| Rc::from("")),
            None => Rc::from(""),
        };
        if !(parameters.is_empty() || parameters.starts_with("<<")) {
            return Err(unreadable());
        }
        let p = match permission(&parameters)? {
            Some(p) => Some(p),
            // Without `/P`, a certification allows filling forms and signing.
            None if method == "/DocMDP" => Some(2),
            None => None,
        };
        fewest = match (fewest, p) {
            (Some(fewest), Some(p)) => Some(p.min(fewest)),
            (fewest, p) => fewest.or(p),
        };
    }
    Ok(fewest)
}

/// `/P` of a dictionary of permissions (transform parameters, a lock), 1 to 3, if it has one.
fn permission(dictionary: &str) -> Result<Option<u8>, String> {
    parse::entry(dictionary, "/P")
        .map(|p| {
            p.trim()
                .parse()
                .ok()
                .filter(|p| (1..=3).contains(p))
                .ok_or_else(|| "the permissions of a signature of the PDF cannot be read".to_owned())
        })
        .transpose()
}

/// The dictionaries and references of an array (`[<<…>> 5 0 R]`), each as its text, without
/// its nulls; `None` if it has anything else.
fn items(array: &str) -> Option<Vec<&str>> {
    let inner = array.trim().strip_prefix('[')?.strip_suffix(']')?;
    let bytes = inner.as_bytes();
    let mut items = Vec::new();
    let mut at = parse::skip_whitespace(bytes, 0);
    while at < bytes.len() {
        if bytes[at..].starts_with(b"<<") {
            let end = parse::dictionary_end(bytes, at)?;
            items.push(&inner[at..end]);
            at = end;
        } else if bytes[at..].starts_with(b"null") {
            at += 4;
        } else {
            let (_, after) = parse::number_after(bytes, at)?;
            let (_, after) = parse::number_after(bytes, after)?;
            let end = parse::skip_whitespace(bytes, after);
            if bytes.get(end) != Some(&b'R') {
                return None;
            }
            items.push(&inner[at..=end]);
            at = end + 1;
        }
        at = parse::skip_whitespace(bytes, at);
    }
    Some(items)
}

/// A page of the PDF, with what it inherits from the page tree.
pub(crate) struct Page {
    pub(crate) number: u32,
    pub(crate) dictionary: String,
    inherited: Inherited,
    /// `/UserUnit`, as it is written.
    user_unit: Option<String>,
}

impl Page {
    /// The rectangle of `area` in the page's user space, as `/Rect` takes it.
    pub(crate) fn rect(&self, area: Area) -> Result<[f32; 4], String> {
        let unreadable = |what: &str| format!("the {what} of page {} cannot be read", area.page);
        let media = self
            .inherited
            .media
            .as_deref()
            .ok_or("the page has no media box")?;
        let shown = match &self.inherited.crop {
            Some(crop) => rectangle(crop).ok_or_else(|| unreadable("crop box"))?,
            None => rectangle(media).ok_or_else(|| unreadable("media box"))?,
        };
        let rotate = self.inherited.rotate.as_deref().map_or(Some(0.0), |rotate| {
            rotate
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|rotate| rotate.is_finite() && rotate % 90.0 == 0.0)
        });
        let rotate = rotate.ok_or_else(|| unreadable("rotation"))?;
        let user_unit = match &self.user_unit {
            Some(unit) => unit
                .trim()
                .parse::<f32>()
                .ok()
                .filter(|unit| unit.is_finite() && *unit > 0.0)
                .ok_or_else(|| unreadable("user unit"))?,
            None => 1.0,
        };
        let turns = u8::try_from((rotate / 90.0).rem_euclid(4.0) as i64).unwrap_or(0);
        Geometry {
            shown,
            quarter_turns: turns,
            user_unit,
        }
        .rect(area)
    }
}

/// The largest coordinate of a page's boxes and of a signature's rectangle: ±2^24, the range in
/// which 32-bit floating point numbers (as viewers and Fagus take them) keep every whole unit.
/// Pages are far smaller: ISO 32000-1 (Annex C) sizes them up to 14,400 units, larger ones in
/// larger units (`/UserUnit`).
const MAX_COORDINATE: f64 = 16_777_216.0;

/// Where a page shows its user space.
struct Geometry {
    /// The box the page shows (`/CropBox`, else `/MediaBox`), in its user space.
    shown: [f32; 4],
    /// `/Rotate`, in quarter turns clockwise.
    quarter_turns: u8,
    /// `/UserUnit`: the size of a unit of its user space, in points.
    user_unit: f32,
}

impl Geometry {
    /// The rectangle of `area` in the page's user space, as `/Rect` takes it.
    fn rect(&self, area: Area) -> Result<[f32; 4], String> {
        if [area.x, area.y, area.width, area.height]
            .iter()
            .any(|number| !number.is_finite())
        {
            return Err("the area of the signature is not a finite area".to_owned());
        }
        if !(area.width > 0.0 && area.height > 0.0) {
            return Err("the area of the signature is empty".to_owned());
        }
        if self
            .shown
            .iter()
            .any(|number| f64::from(number.abs()) > MAX_COORDINATE)
        {
            return Err(
                "the boxes of the page are too large for a visible signature (beyond ±16,777,216 units)"
                    .to_owned(),
            );
        }
        let unit = |points: f32| f64::from(points) / f64::from(self.user_unit);
        let (x, y, width, height) = (unit(area.x), unit(area.y), unit(area.width), unit(area.height));
        let [left, bottom, right, top] = self.shown.map(f64::from);
        // From the top left corner of the page as it shows, along its rotation.
        let rect = match self.quarter_turns {
            1 => [left + y, bottom + x, left + y + height, bottom + x + width],
            2 => [right - x - width, bottom + y, right - x, bottom + y + height],
            3 => [right - y - height, top - x - width, right - y, top - x],
            _ => [left + x, top - y - height, left + x + width, top - y],
        };
        // Numbers too large for the page's units, or for whole units to stay whole.
        if rect
            .iter()
            .any(|number| !number.is_finite() || number.abs() > MAX_COORDINATE)
        {
            return Err("the area of the signature is too far from the page".to_owned());
        }
        #[expect(clippy::cast_possible_truncation, reason = "within ±2^24, as checked")]
        let rect = rect.map(|number| number as f32);
        // An area smaller than what the page's units tell apart.
        if !(rect[2] > rect[0] && rect[3] > rect[1]) {
            return Err("the area of the signature is too small for the page's units".to_owned());
        }
        Ok(rect)
    }
}

/// The numbers of a rectangle (`[a b c d]`), normalized to left, bottom, right, top; `None`
/// unless it has four finite numbers.
fn rectangle(value: &str) -> Option<[f32; 4]> {
    let inner = value.trim().strip_prefix('[')?.strip_suffix(']')?;
    let numbers: Vec<f32> = inner
        .split_whitespace()
        .map(|number| number.parse::<f32>().ok().filter(|number| number.is_finite()))
        .collect::<Option<_>>()?;
    let [a, b, c, d] = <[f32; 4]>::try_from(numbers).ok()?;
    Some([a.min(c), b.min(d), a.max(c), b.max(d)])
}

/// The number of `N 0 R`.
pub(crate) fn reference(value: &str) -> Option<u32> {
    let mut parts = value.split_whitespace();
    let number = parts.next()?.parse().ok()?;
    (parts.next()? == "0" && parts.next()? == "R" && parts.next().is_none()).then_some(number)
}

/// The numbers of the references of an array (`[1 0 R 2 0 R]`), without its nulls; `None` if it
/// has anything else.
fn references(array: &str) -> Option<Vec<u32>> {
    let inner = array.trim().strip_prefix('[')?.strip_suffix(']')?;
    let tokens: Vec<&str> = inner.split_whitespace().collect();
    let mut numbers = Vec::new();
    let mut at = 0;
    while at < tokens.len() {
        if tokens[at] == "null" {
            at += 1;
            continue;
        }
        numbers.push(reference(&tokens.get(at..at + 3)?.join(" "))?);
        at += 3;
    }
    Some(numbers)
}

/// An array (`[…]`) with `item` added at its end.
fn append(array: &str, item: &str) -> Result<String, String> {
    let inner = array
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .ok_or_else(|| format!("`{array}` is not an array"))?;
    let inner = inner.trim();
    Ok(if inner.is_empty() {
        format!("[{item}]")
    } else {
        format!("[{inner} {item}]")
    })
}

/// A dictionary with `key` set to `value`: replaced where it has the key, added otherwise.
fn set_entry(dictionary: &str, key: &str, value: &str) -> String {
    if let Some(old) = parse::entry(dictionary, key) {
        // `entry` returns a part of the dictionary: its position follows from the addresses.
        let start = old.as_ptr() as usize - dictionary.as_ptr() as usize;
        let end = start + old.len();
        let space = if value.starts_with(['/', '<', '[', '(']) {
            ""
        } else {
            " "
        };
        return format!("{}{space}{value}{}", &dictionary[..start], &dictionary[end..]);
    }
    let open = dictionary.trim_end();
    let open = open.strip_suffix(">>").unwrap_or(open);
    let space = if value.starts_with(['/', '<', '[', '(']) {
        ""
    } else {
        " "
    };
    format!("{open}{key}{space}{value}>>")
}

/// The form of a PDF, and its array of fields, each with the number of the object it is if it
/// is one of its own.
pub(crate) struct Form {
    pub(crate) number: Option<u32>,
    /// The form's dictionary (`<<>>` for a PDF without a form).
    pub(crate) dictionary: String,
    pub(crate) fields_number: Option<u32>,
    /// The array of fields (`[]` for none).
    pub(crate) fields: String,
}

/// A field of the PDF's form, as signing needs to know it: one at its top or a kid of another,
/// with the type and the value it inherits.
pub(crate) struct FormField {
    pub(crate) number: u32,
    /// Its partial name (`/T`).
    pub(crate) name: String,
    /// Whether it is at the top of the form, where its partial name is its whole name.
    pub(crate) top: bool,
    /// Its type (`/FT`), such as `/Sig` or `/Tx`, if it has one.
    pub(crate) kind: Option<Rc<str>>,
    /// Whether it is a signature field (`/FT/Sig`).
    pub(crate) signature: bool,
    /// Whether it has a value: for a signature field, whether it is signed; for others, whether
    /// it is filled in.
    pub(crate) signed: bool,
    /// Its value (`/V`), if it has one: for a signature field, its signature.
    pub(crate) value: Option<Rc<str>>,
    /// The lock of a signature field (`/Lock`), if it has one.
    pub(crate) lock: Option<String>,
}

/// Text of the file shared where it is used more than once.
type Text = Rc<str>;

/// How deeply the fields of a form may nest, more than forms do.
const MAX_FIELD_DEPTH: usize = 32;

/// Where an object is.
#[derive(Clone, Copy)]
enum Location {
    /// At an offset of the file.
    Offset(usize),
    /// In an object stream, at an index.
    Compressed(u32, usize),
    /// Free: deleted, or never used.
    Free,
}

/// The most bytes the streams read for a signing decode to, all together and in every file it
/// reads (the PDF, and the PDF with each update), also without a memory budget: cross-reference
/// streams of more objects than PDF readers handle, and the object streams read for a signature.
const MAX_DECODED: u64 = 1 << 30;

/// What is left of [`MAX_DECODED`] for a signing, shared by the files it reads.
pub(crate) type Allowance = Rc<Cell<u64>>;

/// The whole of [`MAX_DECODED`], for a new signing.
pub(crate) fn allowance() -> Allowance {
    Rc::new(Cell::new(MAX_DECODED))
}

/// What the streams of a file may still decode to, and the memory they hold, charged to the
/// budget while the file is read.
struct Decoding {
    held: budget::Held,
    left: Allowance,
}

/// `data` decompressed with Flate, within what `decoding` has left and the room of the memory
/// budget: `None` if it is larger or cannot be decompressed. A small stream can stand for
/// gigabytes, so it is decoded a piece at a time, and the memory is charged before it is taken.
fn inflate(data: &[u8], decoding: &mut Decoding) -> Option<Vec<u8>> {
    let mut decoder = flate2::read::ZlibDecoder::new(data);
    let mut out = Vec::new();
    let mut piece = vec![0; 64 << 10];
    loop {
        let read = decoder.read(&mut piece).ok()?;
        if read == 0 {
            return Some(out);
        }
        decoding.left.set(decoding.left.get().checked_sub(read as u64)?);
        if out.len() + read > out.capacity() {
            let more = out.capacity().max(piece.len());
            budget::ensure_room(budget::Kind::Resources, more as u64);
            let before = out.capacity();
            out.reserve_exact(more);
            decoding.held.add((out.capacity() - before) as u64);
        }
        out.extend_from_slice(&piece[..read]);
        budget::check_time();
    }
}

/// An object stream, decoded: its data, where its objects start (`/First`), and the numbers and
/// offsets of its objects, in pairs.
struct ObjectStream {
    data: Vec<u8>,
    first: usize,
    pairs: Vec<usize>,
}

/// A finished PDF, read through its cross-reference sections.
pub(crate) struct File<'a> {
    pdf: &'a [u8],
    objects: BTreeMap<u32, Location>,
    /// The offsets of the objects, in order: an object ends before the next one starts, which
    /// bounds the search for its end.
    offsets: Vec<usize>,
    /// The object streams decoded so far, each once (`None` if it cannot be read).
    streams: RefCell<HashMap<u32, Option<Rc<ObjectStream>>>>,
    /// The objects read so far, each once (`None` if it cannot be read).
    bodies: RefCell<HashMap<u32, Option<Rc<str>>>>,
    decoding: RefCell<Decoding>,
    /// The newest trailer, or the dictionary of the newest cross-reference stream.
    pub(crate) trailer: String,
    /// Where the newest cross-reference section starts.
    start: usize,
    /// Whether the newest section is a stream.
    stream: bool,
    /// One more than the highest object number.
    size: u32,
    /// The file key of an encrypted PDF.
    key: Option<[u8; 32]>,
}

impl<'a> File<'a> {
    /// Reads `pdf` through its cross-reference sections, with [`MAX_DECODED`] of its own.
    #[cfg(test)]
    pub(crate) fn read(pdf: &'a [u8]) -> Option<Self> {
        Self::read_within(pdf, &allowance())
    }

    /// Reads `pdf` through its cross-reference sections, its streams decoding to what is left
    /// of `allowance`.
    pub(crate) fn read_within(pdf: &'a [u8], allowance: &Allowance) -> Option<Self> {
        let startxref = parse::rfind(pdf, b"startxref")?;
        let start = parse::number_after(pdf, startxref + 9)?.0;
        let mut objects = BTreeMap::new();
        let mut position = start;
        let mut newest: Option<(String, bool)> = None;
        let mut seen = Vec::new();
        let mut decoding = Decoding {
            held: budget::hold(budget::Kind::Resources, 0),
            left: Rc::clone(allowance),
        };
        // Sections back through `/Prev`, newest first; the newest location of an object wins.
        for _ in 0..64 {
            // A section that points back to itself or a newer one: the file ends there.
            if seen.contains(&position) {
                break;
            }
            seen.push(position);
            budget::check_time_now();
            // The section's own entries, free ones too: an object a newer section frees is
            // gone, whatever older sections say of it.
            let mut section = BTreeMap::new();
            let trailer = if pdf.get(position..)?.starts_with(b"xref") {
                table(pdf, position + 4, &mut section)?
            } else {
                xref_stream(pdf, position, &mut section, &mut decoding)?
            };
            let stream = !pdf.get(position..)?.starts_with(b"xref");
            let previous = parse::entry(&trailer, "/Prev").and_then(|value| value.trim().parse().ok());
            // A hybrid file's table points to a stream with more objects, which its table may
            // list as free for readers that know no streams.
            if let Some(hybrid) =
                parse::entry(&trailer, "/XRefStm").and_then(|value| value.trim().parse().ok())
            {
                let mut hidden = BTreeMap::new();
                xref_stream(pdf, hybrid, &mut hidden, &mut decoding)?;
                for (number, location) in hidden {
                    if matches!(section.get(&number), None | Some(Location::Free)) {
                        section.insert(number, location);
                    }
                }
            }
            for (number, location) in section {
                objects.entry(number).or_insert(location);
            }
            newest.get_or_insert((trailer, stream));
            match previous {
                Some(previous) => position = previous,
                None => break,
            }
        }
        let (trailer, stream) = newest?;
        let size = object_number(parse::entry(&trailer, "/Size")?.trim().parse().ok()?)?;
        let size = size.max(objects.keys().next_back().map_or(0, |last| last + 1));
        let mut offsets: Vec<usize> = objects
            .values()
            .filter_map(|location| match location {
                Location::Offset(offset) => Some(*offset),
                Location::Compressed(..) | Location::Free => None,
            })
            .collect();
        offsets.sort_unstable();
        offsets.dedup();
        Some(Self {
            pdf,
            objects,
            offsets,
            streams: RefCell::new(HashMap::new()),
            bodies: RefCell::new(HashMap::new()),
            decoding: RefCell::new(decoding),
            trailer,
            start,
            stream,
            size,
            key: None,
        })
    }

    /// Whether the file has object `number`, not free.
    fn has(&self, number: u32) -> bool {
        matches!(
            self.objects.get(&number),
            Some(Location::Offset(_) | Location::Compressed(..))
        )
    }

    /// Reads the objects of an encrypted PDF with its file key.
    pub(crate) fn unlock(&mut self, key: [u8; 32]) {
        self.key = Some(key);
    }

    /// The number of the catalog.
    pub(crate) fn root(&self) -> Result<u32, String> {
        reference(parse::entry(&self.trailer, "/Root").ok_or("the PDF has no catalog")?)
            .ok_or_else(|| "the PDF's catalog is not an indirect object".to_owned())
    }

    /// The catalog.
    pub(crate) fn catalog(&self) -> Result<Rc<str>, String> {
        self.dictionary(self.root()?)
    }

    /// The object `number` at `offset`, found in the file up to where the next object starts.
    fn object_at(&self, number: u32, offset: usize) -> Option<parse::Object> {
        let next = self.offsets.partition_point(|&start| start <= offset);
        let end = self.offsets.get(next).copied().unwrap_or(self.pdf.len());
        parse::object(self.pdf.get(..end)?, number, offset)
    }

    /// Object stream `number`, decoded once.
    fn object_stream(&self, number: u32) -> Option<Rc<ObjectStream>> {
        if let Some(stream) = self.streams.borrow().get(&number) {
            return stream.clone();
        }
        let decoded = (|| {
            let Some(Location::Offset(offset)) = self.objects.get(&number).copied() else {
                return None;
            };
            let object = self.object_at(number, offset)?;
            let (dictionary, data) = stream(
                self.pdf,
                &object,
                self.key.as_ref(),
                &mut self.decoding.borrow_mut(),
            )?;
            let first: usize = parse::entry(&dictionary, "/First")?.trim().parse().ok()?;
            let pairs = numbers(std::str::from_utf8(data.get(..first)?).ok()?)?;
            // Numbers and offsets, the offsets in order and inside the data (ISO 32000-1,
            // §7.5.7): objects that overlap could each stand for nearly all of it.
            if pairs.len() % 2 != 0
                || !pairs
                    .chunks(2)
                    .map(|pair| pair[1])
                    .is_sorted_by(|before, after| before < after)
                || pairs
                    .last()
                    .is_some_and(|&last| first.checked_add(last).is_none_or(|end| end > data.len()))
            {
                return None;
            }
            Some(Rc::new(ObjectStream { data, first, pairs }))
        })();
        self.streams.borrow_mut().insert(number, decoded.clone());
        decoded
    }

    /// The encryption dictionary, if the PDF is encrypted.
    pub(crate) fn encryption(&self) -> Result<Option<String>, String> {
        match parse::entry(&self.trailer, "/Encrypt").map(str::trim) {
            None => Ok(None),
            Some(dictionary) if dictionary.starts_with("<<") => Ok(Some(dictionary.to_owned())),
            Some(dictionary) => {
                let number = reference(dictionary).ok_or("the PDF's encryption cannot be read")?;
                self.dictionary(number)
                    .map(|dictionary| Some(dictionary.to_string()))
            }
        }
    }

    /// Whether object `number` lies in an object stream, where its strings are not encrypted
    /// on their own.
    fn compressed(&self, number: u32) -> bool {
        matches!(self.objects.get(&number), Some(Location::Compressed(..)))
    }

    /// The fields of a form's array of fields (`[…]`), with their names as text.
    /// The fields of a form's array of fields (`[…]`) and their kids, in order, with their names
    /// as text. A reference to an object the file does not have is null, and left out; a field
    /// that cannot be read makes the form unreadable.
    pub(crate) fn fields(&self, array: &str) -> Result<Vec<FormField>, String> {
        let unreadable = || "the form's fields cannot be read".to_owned();
        let mut fields = Vec::new();
        let mut seen = std::collections::HashSet::new();
        // Fields to read, the next last: number, depth, and the type and value inherited.
        let mut pending: Vec<(u32, usize, Option<Text>, Option<Text>)> = references(array)
            .ok_or_else(unreadable)?
            .into_iter()
            .rev()
            .map(|number| (number, 0, None, None))
            .collect();
        while let Some((number, depth, kind, value)) = pending.pop() {
            budget::check_time();
            if !self.has(number) {
                continue;
            }
            // A field reached again (listed in /Fields and among its parent's kids, as files
            // have it, or in a loop) counts once.
            if !seen.insert(number) {
                continue;
            }
            if depth > MAX_FIELD_DEPTH {
                return Err("the form's fields are nested too deeply".to_owned());
            }
            let body = self.dictionary(number).map_err(|_| unreadable())?;
            let entry = |key: &str| parse::entry(&body, key).map(|value| value.trim().to_owned());
            let name = entry("/T");
            // A widget of a field, not a field of its own.
            if depth > 0 && name.is_none() && entry("/Subtype").as_deref() == Some("/Widget") {
                continue;
            }
            // Inherited values are shared, however many kids there are.
            let kind = entry("/FT").map(Rc::from).or(kind);
            let value = entry("/V")
                .map(Rc::from)
                .or(value)
                .filter(|value| &**value != "null");
            if let Some(kids) = entry("/Kids") {
                let kids = self.resolve(&kids)?.unwrap_or_else(|| Rc::from("[]"));
                let kids = references(&kids).ok_or_else(unreadable)?;
                pending.extend(
                    kids.into_iter()
                        .rev()
                        .map(|kid| (kid, depth + 1, kind.clone(), value.clone())),
                );
            }
            let signature = kind.as_deref() == Some("/Sig");
            fields.push(FormField {
                number,
                name: name.map(|name| self.text(number, &name)).unwrap_or_default(),
                top: depth == 0,
                signature,
                signed: value.is_some(),
                kind,
                value,
                lock: entry("/Lock"),
            });
        }
        Ok(fields)
    }

    /// The form of the catalog and its array of fields.
    pub(crate) fn form(&self, catalog: &str) -> Result<Form, String> {
        let (number, dictionary) = match parse::entry(catalog, "/AcroForm").map(str::trim) {
            None => (None, "<<>>".to_owned()),
            Some(form) if form.starts_with("<<") => (None, form.to_owned()),
            Some(form) => {
                let number = reference(form).ok_or("the PDF's form cannot be read")?;
                (Some(number), self.dictionary(number)?.to_string())
            }
        };
        let (fields_number, fields) = match parse::entry(&dictionary, "/Fields").map(str::trim) {
            None => (None, "[]".to_owned()),
            Some(array) if array.starts_with('[') => (None, array.to_owned()),
            Some(array) => {
                let number = reference(array).ok_or("the form's fields cannot be read")?;
                (Some(number), self.body(number)?.trim().to_owned())
            }
        };
        Ok(Form {
            number,
            dictionary,
            fields_number,
            fields,
        })
    }

    /// The certification of the PDF: the signature its permissions name (`/Perms/DocMDP`), if
    /// it has one.
    pub(crate) fn certification(&self, catalog: &str) -> Result<Option<Rc<str>>, String> {
        let unreadable = || "the certification of the PDF cannot be read".to_owned();
        let Some(perms) = parse::entry(catalog, "/Perms") else {
            return Ok(None);
        };
        let Some(perms) = self.resolve(perms)? else {
            return Ok(None);
        };
        if !perms.starts_with("<<") {
            return Err(unreadable());
        }
        let Some(certification) = parse::entry(&perms, "/DocMDP") else {
            return Ok(None);
        };
        match self.resolve(certification)? {
            Some(signature) if signature.starts_with("<<") => Ok(Some(signature)),
            Some(_) => Err(unreadable()),
            None => Ok(None),
        }
    }

    /// `value`, or the object it refers to: `None` for `null` and for a reference to an object
    /// the file does not have (which is null, ISO 32000-1, §7.3.10).
    fn resolve(&self, value: &str) -> Result<Option<Rc<str>>, String> {
        let value = value.trim();
        match reference(value) {
            Some(number) if !self.has(number) => Ok(None),
            Some(number) => self.body(number).map(Some),
            None if value == "null" => Ok(None),
            None => Ok(Some(Rc::from(value))),
        }
    }

    /// A text string of object `number`, decrypted where the PDF is encrypted.
    fn text(&self, number: u32, value: &str) -> String {
        let bytes = if value.starts_with('(') && value.ends_with(')') && value.len() >= 2 {
            encrypt::literal(&value.as_bytes()[1..value.len() - 1])
        } else if value.starts_with('<') && value.ends_with('>') {
            encrypt::unhex(value.trim_matches(['<', '>']).as_bytes())
        } else {
            return String::new();
        };
        let bytes = match self.key {
            Some(key) if !self.compressed(number) => encrypt::decrypt(&key, &bytes).unwrap_or_default(),
            _ => bytes,
        };
        match bytes.strip_prefix(&[0xFE, 0xFF]) {
            Some(utf16) => String::from_utf16_lossy(
                &utf16
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&pair| u16::from_be_bytes(pair))
                    .collect::<Vec<_>>(),
            ),
            None => bytes.iter().map(|&byte| char::from(byte)).collect(),
        }
    }

    /// The text of object `number`: what lies between `obj` and `endobj`.
    /// Each object is read once: later reads share its text (or that it cannot be read), which
    /// is charged to the memory budget while the file is read.
    fn body(&self, number: u32) -> Result<Rc<str>, String> {
        budget::check_time();
        let missing = || format!("object {number} of the PDF cannot be read");
        if let Some(body) = self.bodies.borrow().get(&number) {
            return body.clone().ok_or_else(missing);
        }
        let body = self.read_body(number);
        if let Some(body) = &body {
            self.decoding.borrow_mut().held.add(body.len() as u64);
        }
        self.bodies.borrow_mut().insert(number, body.clone());
        body.ok_or_else(missing)
    }

    /// The text of object `number` as the file has it, if it can be read.
    fn read_body(&self, number: u32) -> Option<Rc<str>> {
        let bytes = match *self.objects.get(&number)? {
            Location::Offset(offset) => {
                let object = self.object_at(number, offset)?;
                if object.data.is_some() {
                    return None;
                }
                parse::trim(&self.pdf[object.body]).to_vec()
            }
            Location::Free => return None,
            Location::Compressed(stream, index) => compressed(&*self.object_stream(stream)?, number, index)?,
        };
        String::from_utf8(bytes).ok().map(Rc::from)
    }

    /// The text of object `number`, which must be a dictionary.
    pub(crate) fn dictionary(&self, number: u32) -> Result<Rc<str>, String> {
        let body = self.body(number)?;
        if body.starts_with("<<") {
            Ok(body)
        } else {
            Err(format!("object {number} of the PDF is not a dictionary"))
        }
    }

    /// The number of pages, walked through the page tree, and page `index` (from 0) with what it
    /// inherits, if `index` is given and the PDF has it. A page tree with a node twice (in a loop
    /// or under two parents), nested deeper than [`MAX_PAGE_DEPTH`], or with a node whose
    /// `/Count` is not the number of pages under it cannot be read: readers would not agree on
    /// its pages.
    pub(crate) fn pages(&self, catalog: &str, index: Option<usize>) -> Result<(usize, Option<Page>), String> {
        let root = parse::entry(catalog, "/Pages")
            .and_then(reference)
            .ok_or("the PDF has no pages")?;
        let mut walk = Walk {
            seen: std::collections::HashSet::new(),
            count: 0,
            index,
            found: None,
        };
        let count = self.walk(root, 0, &Inherited::default(), &mut walk)?;
        Ok((count, walk.found))
    }

    /// Walks the page tree from `node`, at `depth`, with what it inherits; the number of pages
    /// under it.
    fn walk(&self, node: u32, depth: usize, inherited: &Inherited, walk: &mut Walk) -> Result<usize, String> {
        if depth > MAX_PAGE_DEPTH {
            return Err("the page tree of the PDF is nested too deeply".to_owned());
        }
        if !walk.seen.insert(node) {
            return Err("the page tree of the PDF cannot be read: it has a page or a node twice".to_owned());
        }
        let dictionary = self.dictionary(node)?;
        let value = |key: &str| -> Result<Option<Rc<str>>, String> {
            parse::entry(&dictionary, key).map_or(Ok(None), |value| self.resolve(value))
        };
        let inherited = Inherited {
            media: value("/MediaBox")?.or_else(|| inherited.media.clone()),
            crop: value("/CropBox")?.or_else(|| inherited.crop.clone()),
            rotate: value("/Rotate")?.or_else(|| inherited.rotate.clone()),
        };
        let kind = parse::entry(&dictionary, "/Type").map(str::trim);
        let kids = parse::entry(&dictionary, "/Kids");
        if kind == Some("/Page") || kind != Some("/Pages") && kids.is_none() {
            if walk.index == Some(walk.count) {
                walk.found = Some(Page {
                    number: node,
                    user_unit: parse::entry(&dictionary, "/UserUnit").map(|unit| unit.trim().to_owned()),
                    dictionary: dictionary.to_string(),
                    inherited,
                });
            }
            walk.count += 1;
            return Ok(1);
        }
        let unreadable = || "the page tree of the PDF cannot be read".to_owned();
        let kids = self
            .resolve(kids.ok_or_else(unreadable)?)?
            .and_then(|kids| references(&kids))
            .ok_or_else(unreadable)?;
        let mut count = 0;
        for kid in kids {
            count += self.walk(kid, depth + 1, &inherited, walk)?;
        }
        let declared =
            parse::entry(&dictionary, "/Count").and_then(|count| count.trim().parse::<usize>().ok());
        if declared != Some(count) {
            return Err(format!(
                "the page tree of the PDF is inconsistent: a node has {count} pages under it, but {}",
                declared.map_or_else(
                    || "no /Count that says so".to_owned(),
                    |declared| format!("/Count {declared}")
                )
            ));
        }
        Ok(count)
    }
}

/// How deeply page trees may nest: far more than files have (a balanced tree of 10 kids a node
/// holds a million pages in 6 levels).
const MAX_PAGE_DEPTH: usize = 64;

/// The page tree as [`File::pages`] walks it: the nodes seen, the pages so far, and the page
/// looked for.
struct Walk {
    seen: std::collections::HashSet<u32>,
    count: usize,
    index: Option<usize>,
    found: Option<Page>,
}

/// What a page inherits from the nodes above it (ISO 32000-1, §7.7.3.4).
#[derive(Clone, Default)]
struct Inherited {
    media: Option<Rc<str>>,
    crop: Option<Rc<str>>,
    rotate: Option<Rc<str>>,
}

/// Reads a cross-reference table from `position` (after `xref`) and returns its trailer.
fn table(pdf: &[u8], mut position: usize, objects: &mut BTreeMap<u32, Location>) -> Option<String> {
    loop {
        position = parse::skip_whitespace(pdf, position);
        if pdf.get(position..)?.starts_with(b"trailer") {
            break;
        }
        let (first, after) = parse::number_after(pdf, position)?;
        let (count, after) = parse::number_after(pdf, after)?;
        position = parse::skip_whitespace(pdf, after);
        for entry in 0..count {
            if entry % 1024 == 0 {
                budget::check_time();
            }
            let line = pdf.get(position..position + 18)?;
            let offset: usize = std::str::from_utf8(&line[..10]).ok()?.parse().ok()?;
            let number = object_number(first.checked_add(entry)?)?;
            objects.entry(number).or_insert(if line[17] == b'n' {
                Location::Offset(offset)
            } else {
                Location::Free
            });
            position = parse::skip_whitespace(pdf, position + 18);
        }
    }
    let dictionary = parse::skip_whitespace(pdf, position + 7);
    let end = parse::dictionary_end(pdf, dictionary)?;
    Some(std::str::from_utf8(&pdf[dictionary..end]).ok()?.to_owned())
}

/// Reads the cross-reference stream at `offset` and returns its dictionary.
fn xref_stream(
    pdf: &[u8],
    offset: usize,
    objects: &mut BTreeMap<u32, Location>,
    decoding: &mut Decoding,
) -> Option<String> {
    let number = u32::try_from(parse::number_after(pdf, offset)?.0).ok()?;
    let (dictionary, data) = stream(pdf, &parse::object(pdf, number, offset)?, None, decoding)?;
    if parse::entry(&dictionary, "/Type")?.trim() != "/XRef" {
        return None;
    }
    let widths = numbers(parse::entry(&dictionary, "/W")?)?;
    // A field of more than 8 bytes holds no number of a file.
    let [kind_width, second_width, third_width] = widths[..] else {
        return None;
    };
    if widths.iter().any(|&width| width > 8) {
        return None;
    }
    let size = parse::entry(&dictionary, "/Size")?.trim().parse::<usize>().ok()?;
    let index = match parse::entry(&dictionary, "/Index") {
        Some(index) => numbers(index)?,
        None => vec![0, size],
    };
    let row = kind_width + second_width + third_width;
    if row == 0 {
        return None;
    }
    let field = |bytes: &[u8]| {
        bytes
            .iter()
            .fold(0_usize, |value, &byte| value << 8 | usize::from(byte))
    };
    let mut rows = data.chunks_exact(row);
    for pair in index.chunks(2) {
        let [first, count] = pair[..] else {
            return None;
        };
        for entry in 0..count {
            if entry % 1024 == 0 {
                budget::check_time();
            }
            let row = rows.next()?;
            // A missing type field means type 1.
            let kind = if kind_width == 0 {
                1
            } else {
                field(&row[..kind_width])
            };
            let second = field(&row[kind_width..kind_width + second_width]);
            let third = field(&row[kind_width + second_width..]);
            let number = object_number(first.checked_add(entry)?)?;
            match kind {
                1 => {
                    objects.entry(number).or_insert(Location::Offset(second));
                }
                2 => {
                    objects
                        .entry(number)
                        .or_insert(Location::Compressed(u32::try_from(second).ok()?, third));
                }
                // Free, and types a reader does not know (ISO 32000-1, §7.5.8.3): null.
                _ => {
                    objects.entry(number).or_insert(Location::Free);
                }
            }
        }
    }
    Some(dictionary)
}

/// The dictionary and the decoded data of the stream `object` of `pdf`, decrypted with `key`.
fn stream(
    pdf: &[u8],
    object: &parse::Object,
    key: Option<&[u8; 32]>,
    decoding: &mut Decoding,
) -> Option<(String, Vec<u8>)> {
    let data = pdf.get(object.data.clone()?)?;
    let decrypted;
    let data = match key {
        Some(key) => {
            decrypted = encrypt::decrypt(key, data)?;
            &decrypted[..]
        }
        None => data,
    };
    let start = parse::skip_whitespace(pdf, object.body.start);
    let end = parse::dictionary_end(pdf, start)?;
    let dictionary = std::str::from_utf8(&pdf[start..end]).ok()?.to_owned();
    // No filter, or Flate alone (also as an array of one), with or without a predictor.
    let filter = parse::entry(&dictionary, "/Filter").map(|filter| {
        let filter = filter.trim();
        filter
            .strip_prefix('[')
            .and_then(|inner| inner.strip_suffix(']'))
            .unwrap_or(filter)
            .trim()
    });
    let data = match filter {
        None | Some("") => {
            decoding.held.add(data.len() as u64);
            data.to_vec()
        }
        Some("/FlateDecode") => {
            let mut data = inflate(data, decoding)?;
            let parameters = parameters(&dictionary)?;
            if !parameters.is_empty() {
                unpredict(&mut data, parameters)?;
            }
            data
        }
        Some(_) => return None,
    };
    Some((dictionary, data))
}

/// The parameters of the one filter of a stream (`/DecodeParms`), a dictionary: empty for none,
/// `None` if they cannot be read.
fn parameters(dictionary: &str) -> Option<&str> {
    let Some(value) = parse::entry(dictionary, "/DecodeParms").map(str::trim) else {
        return Some("");
    };
    let value = value
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .map_or(value, str::trim);
    if value.is_empty() || value == "null" {
        return Some("");
    }
    // A dictionary, and only one.
    (value.starts_with("<<") && parse::dictionary_end(value.as_bytes(), 0) == Some(value.len()))
        .then_some(value)
}

/// Undoes the predictor of Flate's `parameters` (ISO 32000-1, §7.4.4.4) on `data`, as cross-
/// reference streams and object streams use them: PNG predictors (10 and up) and TIFF predictor
/// 2 of 8-bit components. `None` for others, or parameters that cannot be read.
fn unpredict(data: &mut Vec<u8>, parameters: &str) -> Option<()> {
    let value = |key: &str, default: usize| -> Option<usize> {
        parse::entry(parameters, key).map_or(Some(default), |value| value.trim().parse().ok())
    };
    let predictor = value("/Predictor", 1)?;
    let colors = value("/Colors", 1)?;
    let bits = value("/BitsPerComponent", 8)?;
    let columns = value("/Columns", 1)?;
    if predictor == 1 {
        return Some(());
    }
    if colors == 0 || columns == 0 || ![1, 2, 4, 8, 16].contains(&bits) {
        return None;
    }
    let row = colors.checked_mul(bits)?.checked_mul(columns)?.div_ceil(8);
    match predictor {
        2 => {
            // Each component the difference to the one of the pixel before.
            if bits != 8 {
                return None;
            }
            for row in data.chunks_mut(row) {
                for at in colors..row.len() {
                    row[at] = row[at].wrapping_add(row[at - colors]);
                }
            }
        }
        10.. => {
            // Each row after a byte that names its filter, against the row decoded before. The
            // rows are decoded into the same data, each one byte further to the front.
            let pixel = (colors * bits / 8).max(1);
            let rows = data.len() / (row + 1);
            for index in 0..rows {
                let (input, output) = (index * (row + 1), index * row);
                let filter = data[input];
                for at in 0..row {
                    let raw = data[input + 1 + at];
                    let left = if at >= pixel { data[output + at - pixel] } else { 0 };
                    let up = if index > 0 { data[output - row + at] } else { 0 };
                    let up_left = if index > 0 && at >= pixel {
                        data[output - row + at - pixel]
                    } else {
                        0
                    };
                    data[output + at] = match filter {
                        0 => raw,
                        1 => raw.wrapping_add(left),
                        2 => raw.wrapping_add(up),
                        3 => raw.wrapping_add(left.midpoint(up)),
                        4 => raw.wrapping_add(paeth(left, up, up_left)),
                        _ => return None,
                    };
                }
            }
            data.truncate(rows * row);
        }
        _ => return None,
    }
    Some(())
}

/// The predictor of PNG's Paeth filter: of the bytes to the left, above and above left, the one
/// closest to their sum less the one above left.
fn paeth(left: u8, up: u8, up_left: u8) -> u8 {
    let estimate = i16::from(left) + i16::from(up) - i16::from(up_left);
    let distance = |byte: u8| (estimate - i16::from(byte)).abs();
    if distance(left) <= distance(up) && distance(left) <= distance(up_left) {
        left
    } else if distance(up) <= distance(up_left) {
        up
    } else {
        up_left
    }
}

/// Object `number`, at `index` of the object stream `stream`.
fn compressed(stream: &ObjectStream, number: u32, index: usize) -> Option<Vec<u8>> {
    let ObjectStream { data, first, pairs } = stream;
    let first = *first;
    let at = index.checked_mul(2)?;
    let found = *pairs.get(at)?;
    if found != number as usize {
        return None;
    }
    let start = first.checked_add(*pairs.get(at.checked_add(1)?)?)?;
    let end = match pairs.get(at.checked_add(3)?) {
        Some(next) => first.checked_add(*next)?,
        None => data.len(),
    };
    Some(parse::trim(data.get(start..end)?).to_vec())
}

/// The most objects a PDF may have to be signed: more than PDF readers handle (8,388,607, ISO
/// 32000-1, Annex C), and few enough that the numbers of the update's objects stay numbers.
const MAX_OBJECTS: usize = 1 << 30;

/// `number` as the number of an object, if it is one below [`MAX_OBJECTS`].
fn object_number(number: usize) -> Option<u32> {
    if number < MAX_OBJECTS {
        u32::try_from(number).ok()
    } else {
        None
    }
}

/// The numbers of a text like `[1 2 3]`.
fn numbers(text: &str) -> Option<Vec<usize>> {
    text.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split_whitespace()
        .map(|number| number.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Area, Geometry};

    fn page(quarter_turns: u8, user_unit: f32) -> Geometry {
        Geometry {
            shown: [0.0, 0.0, 200.0, 100.0],
            quarter_turns,
            user_unit,
        }
    }

    const AREA: Area = Area {
        page: 1,
        x: 10.0,
        y: 5.0,
        width: 40.0,
        height: 20.0,
    };

    #[test]
    fn places_areas_from_the_top_left_corner_as_the_page_shows() {
        assert_eq!(page(0, 1.0).rect(AREA).expect("rect"), [10.0, 75.0, 50.0, 95.0]);
        // Turned a quarter clockwise, the left edge of its user space is its top.
        assert_eq!(page(1, 1.0).rect(AREA).expect("rect"), [5.0, 10.0, 25.0, 50.0]);
        assert_eq!(page(2, 1.0).rect(AREA).expect("rect"), [150.0, 5.0, 190.0, 25.0]);
        assert_eq!(page(3, 1.0).rect(AREA).expect("rect"), [175.0, 50.0, 195.0, 90.0]);
        // Units of two points: the area takes half as many.
        assert_eq!(page(0, 2.0).rect(AREA).expect("rect"), [5.0, 87.5, 25.0, 97.5]);
        assert!(
            page(0, 1.0)
                .rect(Area {
                    height: f32::NAN,
                    ..AREA
                })
                .is_err()
        );
        // Numbers that are none, or that grow too large in the page's units.
        for area in [
            Area {
                width: f32::INFINITY,
                ..AREA
            },
            Area {
                x: f32::NEG_INFINITY,
                ..AREA
            },
            Area {
                x: 3e38,
                width: 3e38,
                ..AREA
            },
        ] {
            assert!(page(0, 1.0).rect(area).is_err(), "{area:?}");
        }
        assert!(page(0, 1e-40).rect(AREA).is_err());
        assert_eq!(rectangle("[0 0 inf 100]"), None);
        assert_eq!(rectangle("[0 0 NaN 100]"), None);
        assert_eq!(rectangle("[0 0 1e39 100]"), None);
        assert_eq!(rectangle("[ 10 100 0 -5 ]"), Some([0.0, -5.0, 10.0, 100.0]));
        // Boxes and rectangles beyond ±2^24 units, where numbers lose their whole units.
        let huge = Geometry {
            shown: [0.0, 0.0, 200.0, 1e20],
            quarter_turns: 0,
            user_unit: 1.0,
        };
        assert!(huge.rect(AREA).is_err());
        assert!(page(0, 1.0).rect(Area { y: -2e7, ..AREA }).is_err());
        assert!(page(0, 1e-6).rect(AREA).is_err());
        // An area that the page's units cannot tell apart from none.
        let far = Geometry {
            shown: [16_000_000.0, 0.0, 16_000_200.0, 100.0],
            quarter_turns: 0,
            user_unit: 1.0,
        };
        assert!(far.rect(Area { width: 0.1, ..AREA }).is_err());
    }

    use super::*;

    /// A PDF of a catalog, a page tree and a page, with a cross-reference stream of `widths`
    /// (`/W`), `index` (`/Index`, if any) and the rows `rows`, unfiltered.
    fn with_xref_stream(widths: &str, index: Option<&str>, rows: &[u8]) -> Vec<u8> {
        let mut pdf = b"%PDF-1.7\n".to_vec();
        for (number, body) in [
            (1, "<</Type/Catalog/Pages 2 0 R>>"),
            (2, "<</Type/Pages/Kids[3 0 R]/Count 1>>"),
            (3, "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>"),
        ] {
            pdf.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
        }
        let xref = pdf.len();
        let index = index.map_or_else(String::new, |index| format!("/Index{index}"));
        pdf.extend_from_slice(
            format!(
                "4 0 obj\n<</Type/XRef/Size 5/W{widths}{index}/Root 1 0 R/Length {}>>\nstream\n",
                rows.len()
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(rows);
        pdf.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{xref}\n%%EOF\n").as_bytes());
        pdf
    }

    #[test]
    fn refuses_cross_reference_streams_whose_numbers_overflow() {
        // Fields wider than a number of 8 bytes.
        let pdf = with_xref_stream("[18446744073709551615 2 0]", None, &[1; 20]);
        assert!(File::read(&pdf).is_none());
        assert!(File::read(&with_xref_stream("[9 1 0]", None, &[1; 40])).is_none());
        // Objects numbered past the end of the numbers.
        let pdf = with_xref_stream("[1 1 0]", Some("[18446744073709551615 2]"), &[1, 0, 1, 0]);
        assert!(File::read(&pdf).is_none());
        let pdf = with_xref_stream("[1 1 0]", Some("[4294967295 2]"), &[1, 0, 1, 0]);
        assert!(File::read(&pdf).is_none());
        // A /Size no update could count on from.
        let pdf = with_xref_stream("[1 4 0]", Some("[0 1]"), &[1, 0, 0, 0, 0])
            .replace_bytes(b"/Size 5", b"/Size 4294967295");
        assert!(File::read(&pdf).is_none());
    }

    /// A file of the object stream 7 of `header` and `objects` (`/First` after the header), with
    /// objects 5 and 6 in it at the indexes 0 and 1.
    fn with_object_stream(header: &str, objects: &str) -> (Vec<u8>, usize) {
        let mut pdf = b"%PDF-1.7\n".to_vec();
        let stream = pdf.len();
        pdf.extend_from_slice(
            format!(
                "7 0 obj\n<</Type/ObjStm/N 2/First {}/Length {}>>\nstream\n{header}{objects}\nendstream\nendobj\n",
                header.len(),
                header.len() + objects.len()
            )
            .as_bytes(),
        );
        (pdf, stream)
    }

    fn file_of_stream(pdf: &[u8], stream: usize) -> File<'_> {
        let mut objects = BTreeMap::new();
        objects.insert(7, Location::Offset(stream));
        objects.insert(5, Location::Compressed(7, 0));
        objects.insert(6, Location::Compressed(7, 1));
        File {
            pdf,
            objects,
            offsets: vec![stream],
            streams: RefCell::new(HashMap::new()),
            bodies: RefCell::new(HashMap::new()),
            decoding: RefCell::new(Decoding {
                held: budget::Held::none(budget::Kind::Resources),
                left: allowance(),
            }),
            trailer: String::new(),
            start: 0,
            stream: true,
            size: 9,
            key: None,
        }
    }

    #[test]
    fn refuses_object_streams_whose_objects_overlap() {
        let (pdf, stream) = with_object_stream("5 0 6 8 ", "<</A 1>><</B 2>>");
        let file = file_of_stream(&pdf, stream);
        assert_eq!(&*file.body(5).expect("object 5"), "<</A 1>>");
        assert_eq!(&*file.body(6).expect("object 6"), "<</B 2>>");
        // Offsets out of order (each object then reaches past the next), the same twice, past
        // the data, and a number without an offset.
        for header in ["5 8 6 0 ", "5 0 6 0 ", "5 0 6 99 ", "5 0 6 "] {
            let (pdf, stream) = with_object_stream(header, "<</A 1>><</B 2>>");
            let file = file_of_stream(&pdf, stream);
            assert!(file.body(5).is_err(), "{header}");
            assert!(file.body(6).is_err(), "{header}");
        }
    }

    #[test]
    fn refuses_objects_at_indexes_past_their_object_stream() {
        // Object 5 at an index whose double overflows, and at one past the stream's objects.
        let objects = "5 0 6 9 <<>> <<>>";
        let mut pdf = b"%PDF-1.7\n".to_vec();
        let stream = pdf.len();
        pdf.extend_from_slice(
            format!(
                "7 0 obj\n<</Type/ObjStm/N 2/First 8/Length {}>>\nstream\n{objects}\nendstream\nendobj\n",
                objects.len()
            )
            .as_bytes(),
        );
        let mut objects = BTreeMap::new();
        objects.insert(7, Location::Offset(stream));
        objects.insert(5, Location::Compressed(7, usize::MAX));
        objects.insert(6, Location::Compressed(7, 3));
        objects.insert(8, Location::Compressed(7, 0));
        let file = File {
            pdf: &pdf,
            objects,
            offsets: vec![stream],
            streams: RefCell::new(HashMap::new()),
            bodies: RefCell::new(HashMap::new()),
            decoding: RefCell::new(Decoding {
                held: budget::Held::none(budget::Kind::Resources),
                left: allowance(),
            }),
            trailer: String::new(),
            start: 0,
            stream: true,
            size: 9,
            key: None,
        };
        assert!(file.body(5).is_err());
        assert!(file.body(6).is_err());
        // An object stream that holds another object at that index.
        assert!(file.body(8).is_err());
    }

    /// `rows` of `pixel` bytes a pixel encoded with PNG's filters, the filter of each row by its
    /// index (None, Sub, Up, Average, Paeth, None, …), as an encoder writes them.
    fn png(rows: &[Vec<u8>], pixel: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            let filter = (index % 5) as u8;
            out.push(filter);
            for at in 0..row.len() {
                let left = if at >= pixel { row[at - pixel] } else { 0 };
                let up = if index > 0 { rows[index - 1][at] } else { 0 };
                let up_left = if index > 0 && at >= pixel {
                    rows[index - 1][at - pixel]
                } else {
                    0
                };
                out.push(row[at].wrapping_sub(match filter {
                    0 => 0,
                    1 => left,
                    2 => up,
                    3 => left.midpoint(up),
                    _ => paeth(left, up, up_left),
                }));
            }
        }
        out
    }

    #[test]
    fn undoes_the_predictors_of_flate() {
        // Rows of a cross-reference stream (`/W[1 4 2]`), with each of PNG's filters.
        let rows: Vec<Vec<u8>> = (0_u8..12)
            .map(|index| vec![1, 0, index, 200 - index * 7, index.wrapping_mul(31), 0, index])
            .collect();
        let mut data = png(&rows, 1);
        unpredict(&mut data, "<</Predictor 12/Columns 7>>").expect("decoded");
        assert_eq!(data, rows.concat());
        // Pixels of three bytes, and a row cut short at the end, which is left out.
        let pixels: Vec<Vec<u8>> = rows.iter().map(|row| row[..6].to_vec()).collect();
        let mut data = png(&pixels, 3);
        data.extend_from_slice(&[2, 1, 2]);
        unpredict(
            &mut data,
            "<< /Predictor 15 /Colors 3 /Columns 2 /BitsPerComponent 8 >>",
        )
        .expect("decoded");
        assert_eq!(data, pixels.concat());
        // TIFF's: each byte the difference to the one of the pixel before.
        let mut data = vec![1, 2, 1, 1, 5, 0, 250, 10];
        unpredict(&mut data, "<</Predictor 2/Colors 2/Columns 2>>").expect("decoded");
        assert_eq!(data, [1, 2, 2, 3, 5, 0, 255, 10]);
        // Unknown predictors, filters and parameters.
        assert!(unpredict(&mut vec![0; 8], "<</Predictor 3>>").is_none());
        assert!(unpredict(&mut vec![5, 0], "<</Predictor 12/Columns 1>>").is_none());
        assert!(unpredict(&mut vec![0; 8], "<</Predictor 12/Columns 0>>").is_none());
        assert!(unpredict(&mut vec![0; 8], "<</Predictor 2/BitsPerComponent 4>>").is_none());
        assert_eq!(parameters("<</Filter/FlateDecode>>"), Some(""));
        assert_eq!(parameters("<</DecodeParms[ null ]>>"), Some(""));
        assert_eq!(
            parameters("<</DecodeParms[<</Columns 5>>]>>"),
            Some("<</Columns 5>>")
        );
        assert_eq!(parameters("<</DecodeParms 7 0 R>>"), None);
        assert_eq!(parameters("<</DecodeParms[<<>> <<>>]>>"), None);
    }

    #[test]
    fn reads_cross_reference_streams_with_a_predictor() {
        use std::io::Write as _;
        let mut pdf = b"%PDF-1.5\n".to_vec();
        let mut rows = vec![vec![0; 7]];
        for (number, body) in [
            (1, "<</Type/Catalog/Pages 2 0 R>>"),
            (2, "<</Type/Pages/Kids[3 0 R]/Count 1>>"),
            (3, "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>"),
        ] {
            let mut row = vec![1];
            row.extend_from_slice(&u32::try_from(pdf.len()).expect("offset").to_be_bytes());
            row.extend_from_slice(&[0, 0]);
            rows.push(row);
            pdf.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
        }
        let xref = pdf.len();
        let mut row = vec![1];
        row.extend_from_slice(&u32::try_from(xref).expect("offset").to_be_bytes());
        row.extend_from_slice(&[0, 0]);
        rows.push(row);
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&png(&rows, 1)).expect("written");
        let data = encoder.finish().expect("written");
        pdf.extend_from_slice(
            format!(
                "4 0 obj\n<</Type/XRef/Size 5/W[1 4 2]/Root 1 0 R/Filter [ /FlateDecode ]\
                 /DecodeParms<</Columns 7/Predictor 12>>/Length {}>>\nstream\n",
                data.len()
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(&data);
        pdf.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{xref}\n%%EOF\n").as_bytes());
        let file = File::read(&pdf).expect("readable");
        assert_eq!(
            &*file.catalog().expect("catalog"),
            "<</Type/Catalog/Pages 2 0 R>>"
        );
        assert_eq!(page_count(&file), Ok(1));
    }

    #[test]
    fn decodes_within_one_allowance_for_every_file_a_signing_reads() {
        use std::io::Write as _;
        // A cross-reference stream of 35 bytes, compressed.
        let mut pdf = b"%PDF-1.5\n".to_vec();
        let mut rows = vec![0_u8; 7];
        for (number, body) in [
            (1, "<</Type/Catalog/Pages 2 0 R>>"),
            (2, "<</Type/Pages/Kids[3 0 R]/Count 1>>"),
            (3, "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>"),
        ] {
            rows.push(1);
            rows.extend_from_slice(&u32::try_from(pdf.len()).expect("offset").to_be_bytes());
            rows.extend_from_slice(&[0, 0]);
            pdf.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
        }
        let xref = pdf.len();
        rows.push(1);
        rows.extend_from_slice(&u32::try_from(xref).expect("offset").to_be_bytes());
        rows.extend_from_slice(&[0, 0]);
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&rows).expect("written");
        let data = encoder.finish().expect("written");
        pdf.extend_from_slice(
            format!(
                "4 0 obj\n<</Type/XRef/Size 5/W[1 4 2]/Root 1 0 R/Filter/FlateDecode/Length {}>>\nstream\n",
                data.len()
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(&data);
        pdf.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{xref}\n%%EOF\n").as_bytes());
        // Room for the stream once, not twice: the second file of the signing cannot be read.
        let allowance: Allowance = Rc::new(Cell::new(50));
        assert!(File::read_within(&pdf, &allowance).is_some());
        assert_eq!(allowance.get(), 15);
        assert!(File::read_within(&pdf, &allowance).is_none());
    }

    trait ReplaceBytes {
        fn replace_bytes(self, from: &[u8], to: &[u8]) -> Vec<u8>;
    }

    impl ReplaceBytes for Vec<u8> {
        fn replace_bytes(self, from: &[u8], to: &[u8]) -> Vec<u8> {
            let at = parse::find(&self, from).expect("found");
            [&self[..at], to, &self[at + from.len()..]].concat()
        }
    }

    #[test]
    fn sets_entries_of_dictionaries() {
        assert_eq!(
            set_entry("<</Type/Page/Annots[1 0 R]>>", "/Annots", "[1 0 R 2 0 R]"),
            "<</Type/Page/Annots[1 0 R 2 0 R]>>"
        );
        assert_eq!(
            set_entry("<</Type/Page>>", "/Annots", "[2 0 R]"),
            "<</Type/Page/Annots[2 0 R]>>"
        );
        assert_eq!(
            set_entry("<</SigFlags 1/Fields[]>>", "/SigFlags", "3"),
            "<</SigFlags 3/Fields[]>>"
        );
        assert_eq!(append("[ ]", "4 0 R").expect("array"), "[4 0 R]");
        assert_eq!(append("[1 0 R]", "4 0 R").expect("array"), "[1 0 R 4 0 R]");
        assert_eq!(reference(" 12 0 R "), Some(12));
        assert_eq!(reference("[12 0 R]"), None);
    }
}
