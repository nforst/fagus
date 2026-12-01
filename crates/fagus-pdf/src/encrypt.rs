//! Password protection: the standard security handler of PDF 2.0 with AES-256 (ISO 32000-2,
//! §7.6.4, `/V 5` and `/R 6`).
//!
//! A random file key encrypts every string and stream with AES-256 in CBC mode, each with an
//! initialization vector of its own. The user password (needed to open the file) and the owner
//! password (needed to lift the restrictions) each unlock the file key through the entries `U`
//! and `UE`, `O` and `OE` of the encryption dictionary; `Perms` holds the permissions, encrypted
//! with the file key, so that they cannot be changed unnoticed.
//!
//! The key, salts and initialization vectors come from the operating system, so an encrypted
//! PDF differs from run to run. [`Encryption::seed`] replaces that with a generator from a fixed
//! seed, for tests that compare bytes.

use aes::cipher::block_padding::{NoPadding, Pkcs7};
use aes::cipher::{BlockCipherEncrypt, BlockModeDecrypt, BlockModeEncrypt, KeyInit, KeyIvInit};
use aes::{Aes128, Aes256};
use sha2::{Digest, Sha256, Sha384, Sha512};

use crate::PdfError;
use crate::parse;

/// Something the reader of an encrypted PDF may do without the owner password.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Permission {
    /// Print, in full quality.
    Print,
    /// Print, but only as a low-resolution image; [`Permission::Print`] allows more.
    PrintLowQuality,
    /// Change the content of the document.
    Modify,
    /// Copy or extract text and images.
    Copy,
    /// Add and change annotations (comments), and fill in form fields.
    Annotate,
    /// Fill in form fields, also without [`Permission::Annotate`].
    FillForms,
    /// Insert, delete and rotate pages, and change bookmarks.
    Assemble,
}

impl Permission {
    /// Every permission, which is what an encrypted PDF allows unless told otherwise.
    pub const ALL: [Self; 7] = [
        Self::Print,
        Self::PrintLowQuality,
        Self::Modify,
        Self::Copy,
        Self::Annotate,
        Self::FillForms,
        Self::Assemble,
    ];

    /// The permission named like `print` or `fill-forms`, as the command line and the worker
    /// protocol name them.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|permission| permission.name() == name)
    }

    /// The name of the permission, like `fill-forms`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Print => "print",
            Self::PrintLowQuality => "print-low-quality",
            Self::Modify => "modify",
            Self::Copy => "copy",
            Self::Annotate => "annotate",
            Self::FillForms => "fill-forms",
            Self::Assemble => "assemble",
        }
    }

    /// The bits of `P` (ISO 32000-2, table 22) the permission sets.
    fn bits(self) -> u32 {
        let bit = |number: u32| 1 << (number - 1);
        match self {
            Self::Print => bit(3) | bit(12),
            Self::PrintLowQuality => bit(3),
            Self::Modify => bit(4),
            Self::Copy => bit(5),
            Self::Annotate => bit(6),
            Self::FillForms => bit(9),
            Self::Assemble => bit(11),
        }
    }
}

/// How a PDF is protected with passwords.
///
/// ```
/// use fagus_pdf::{Encryption, Permission};
///
/// let encryption = Encryption::new()
///     .user_password("open sesame")
///     .owner_password("change me")
///     .permissions([Permission::Print, Permission::Copy]);
/// ```
#[derive(Clone, Default)]
pub struct Encryption {
    user_password: Option<String>,
    owner_password: Option<String>,
    /// `None` for every permission.
    permissions: Option<Vec<Permission>>,
    seed: Option<[u8; 32]>,
}

impl std::fmt::Debug for Encryption {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The passwords stay out of logs.
        let hidden = |password: &Option<String>| password.as_ref().map(|_| "…");
        formatter
            .debug_struct("Encryption")
            .field("user_password", &hidden(&self.user_password))
            .field("owner_password", &hidden(&self.owner_password))
            .field("permissions", &self.permissions)
            .field("seed", &self.seed.map(|_| "…"))
            .finish()
    }
}

impl Encryption {
    /// Encryption without passwords yet, allowing everything; it needs a user or an owner
    /// password.
    pub fn new() -> Self {
        Self::default()
    }

    /// The password needed to open the PDF. Without one (or with an empty one), the PDF opens
    /// without a password, with only the permissions given.
    ///
    /// Both passwords are prepared with SASLprep (RFC 4013), as PDF 2.0 requires, and cut to
    /// 127 bytes of UTF-8; one with a character SASLprep forbids (a control or private-use
    /// character, a direction mark) makes writing the PDF fail.
    #[must_use]
    pub fn user_password(mut self, password: impl Into<String>) -> Self {
        self.user_password = Some(password.into());
        self
    }

    /// The password that lifts the restrictions of the permissions. Without one (or with an
    /// empty one), a random password is used, which nobody knows: the restrictions stay.
    #[must_use]
    pub fn owner_password(mut self, password: impl Into<String>) -> Self {
        self.owner_password = Some(password.into());
        self
    }

    /// What the reader may do without the owner password; everything by default. Viewers
    /// enforce the permissions, the encryption does not: whoever can open the file can read
    /// its content.
    #[must_use]
    pub fn permissions(mut self, permissions: impl IntoIterator<Item = Permission>) -> Self {
        self.permissions = Some(permissions.into_iter().collect());
        self
    }

    /// Takes the key, salts and initialization vectors from a generator with this seed instead
    /// of the operating system, so that the same document gives the same bytes. Only for tests:
    /// whoever knows the seed can decrypt the PDF without a password.
    #[must_use]
    pub fn seed(mut self, seed: [u8; 32]) -> Self {
        self.seed = Some(seed);
        self
    }

    /// The value of `P`: the permissions, with the bits that must be set (7, 8, 13 to 32) and
    /// bit 10, the extraction for accessibility, which PDF 2.0 says to set always and PDF/UA
    /// requires (ISO 14289-1, §7.16): no permission takes it away.
    fn p(&self) -> u32 {
        let reserved = 0xFFFF_F0C0;
        let accessibility = 1 << 9;
        let granted = self
            .permissions
            .as_deref()
            .unwrap_or(&Permission::ALL)
            .iter()
            .fold(0, |bits, permission| bits | permission.bits());
        reserved | accessibility | granted
    }
}

/// Where the random bytes come from.
enum Random {
    System,
    /// SHA-256 of the seed and a counter.
    Seeded {
        seed: [u8; 32],
        counter: u64,
    },
}

impl Random {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), PdfError> {
        match self {
            Self::System => getrandom::fill(out).map_err(|error| {
                PdfError::Write(format!(
                    "the operating system gave no random numbers for encryption: {error}"
                ))
            }),
            Self::Seeded { seed, counter } => {
                for chunk in out.chunks_mut(32) {
                    let block = Sha256::new()
                        .chain_update(*seed)
                        .chain_update(counter.to_le_bytes())
                        .finalize();
                    *counter += 1;
                    chunk.copy_from_slice(&block[..chunk.len()]);
                }
                Ok(())
            }
        }
    }

    fn bytes<const N: usize>(&mut self) -> Result<[u8; N], PdfError> {
        let mut bytes = [0; N];
        self.fill(&mut bytes)?;
        Ok(bytes)
    }
}

/// Encrypts the strings and streams of one PDF.
pub(crate) struct Encryptor {
    key: [u8; 32],
    random: Random,
    /// The encryption dictionary, `<<` to `>>`.
    dictionary: String,
    /// Whether the owner password unlocked the file key (or made it): the permissions of the
    /// PDF do not bind its owner.
    owner: bool,
    /// Why encrypting failed, if it did.
    error: Option<PdfError>,
}

impl Encryptor {
    pub(crate) fn new(encryption: &Encryption) -> Result<Self, PdfError> {
        let user = encryption.user_password.as_deref().unwrap_or("");
        let owner = encryption
            .owner_password
            .as_deref()
            .filter(|password| !password.is_empty());
        if user.is_empty() && owner.is_none() {
            return Err(PdfError::Write(
                "encryption needs a user password or an owner password".to_owned(),
            ));
        }
        let user = prepared(user, "user")?;
        let owner = owner.map(|owner| prepared(owner, "owner")).transpose()?;
        let mut random = match encryption.seed {
            Some(seed) => Random::Seeded { seed, counter: 0 },
            None => Random::System,
        };
        let key: [u8; 32] = random.bytes()?;
        // Without an owner password, one nobody knows.
        let random_owner: [u8; 32] = random.bytes()?;
        let owner = owner.as_deref().unwrap_or(&random_owner[..]);
        let user = &user[..];

        // Algorithm 8: U and UE.
        let user_validation: [u8; 8] = random.bytes()?;
        let user_key_salt: [u8; 8] = random.bytes()?;
        let mut u = hash(user, &user_validation, &[]).to_vec();
        u.extend_from_slice(&user_validation);
        u.extend_from_slice(&user_key_salt);
        let ue = wrap(&hash(user, &user_key_salt, &[]), &key);

        // Algorithm 9: O and OE.
        let owner_validation: [u8; 8] = random.bytes()?;
        let owner_key_salt: [u8; 8] = random.bytes()?;
        let mut o = hash(owner, &owner_validation, &u).to_vec();
        o.extend_from_slice(&owner_validation);
        o.extend_from_slice(&owner_key_salt);
        let oe = wrap(&hash(owner, &owner_key_salt, &u), &key);

        // Algorithm 10: Perms.
        let p = encryption.p();
        let mut perms = [0xFF_u8; 16];
        perms[..4].copy_from_slice(&p.to_le_bytes());
        perms[8..12].copy_from_slice(b"Tadb");
        perms[12..].copy_from_slice(&random.bytes::<4>()?);
        let mut block = perms.into();
        Aes256::new(&key.into()).encrypt_block(&mut block);
        let perms: [u8; 16] = block.into();

        let dictionary = format!(
            "<</Filter/Standard/V 5/R 6/Length 256/CF<</StdCF<</AuthEvent/DocOpen/CFM/AESV3/Length 32>>>>\
             /StmF/StdCF/StrF/StdCF/O<{}>/U<{}>/OE<{}>/UE<{}>/P {}/Perms<{}>/EncryptMetadata true>>",
            hex(&o),
            hex(&u),
            hex(&oe),
            hex(&ue),
            p.cast_signed(),
            hex(&perms),
        );
        Ok(Self {
            key,
            random,
            dictionary,
            owner: true,
            error: None,
        })
    }

    /// An encryptor for more objects of a PDF already encrypted: an incremental update. The
    /// file key comes from the PDF's encryption dictionary and a password of `encryption`, the
    /// owner password first, or else the empty user password a PDF that opens without one has.
    pub(crate) fn unlocked(dictionary: &str, encryption: &Encryption) -> Result<Self, String> {
        let passwords = [
            encryption.owner_password.as_deref(),
            encryption.user_password.as_deref(),
            Some(""),
        ];
        let (key, owner) = passwords
            .into_iter()
            .flatten()
            .find_map(|password| unlock(dictionary, password))
            .ok_or_else(|| "the PDF is encrypted, and not with AES-256 and the passwords given".to_owned())?;
        // Other initialization vectors than those of the PDF's own objects.
        let random = match encryption.seed {
            Some(seed) => Random::Seeded {
                seed: Sha256::new()
                    .chain_update(seed)
                    .chain_update(b"update")
                    .finalize()
                    .into(),
                counter: 0,
            },
            None => Random::System,
        };
        Ok(Self {
            key,
            random,
            dictionary: dictionary.to_owned(),
            owner,
            error: None,
        })
    }

    /// Whether the owner password unlocked the file key: otherwise the PDF's permissions (`/P`)
    /// bind what is done with it.
    pub(crate) fn owner(&self) -> bool {
        self.owner
    }

    /// The file key.
    pub(crate) fn key(&self) -> &[u8; 32] {
        &self.key
    }

    /// The encryption dictionary, which itself is not encrypted.
    pub(crate) fn dictionary(&self) -> &str {
        &self.dictionary
    }

    /// Why encrypting failed, after a step returned `None`.
    pub(crate) fn take_error(&mut self) -> Option<PdfError> {
        self.error.take()
    }

    /// The data encrypted with AES-256 in CBC mode, after a random initialization vector, padded
    /// as PKCS #7 says (ISO 32000-2, §7.6.3); `None` if there are no random numbers.
    pub(crate) fn encrypt(&mut self, data: &[u8]) -> Option<Vec<u8>> {
        let iv: [u8; 16] = match self.random.bytes() {
            Ok(iv) => iv,
            Err(error) => {
                self.error = Some(error);
                return None;
            }
        };
        let encrypted =
            cbc::Encryptor::<Aes256>::new(&self.key.into(), &iv.into()).encrypt_padded_vec::<Pkcs7>(data);
        let mut out = Vec::with_capacity(16 + encrypted.len());
        out.extend_from_slice(&iv);
        out.extend_from_slice(&encrypted);
        Some(out)
    }

    /// A direct object (such as the dictionary of a stream) with its strings encrypted, each
    /// written as a hexadecimal string; `None` if a string does not end.
    pub(crate) fn encrypt_strings(&mut self, object: &[u8]) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(object.len());
        let mut position = 0;
        while let Some(&byte) = object.get(position) {
            match byte {
                b'(' => {
                    let end = parse::string_end(object, position)?;
                    let encrypted = self.encrypt(&literal(&object[position + 1..end]))?;
                    hex_string(&mut out, &encrypted);
                    position = end + 1;
                }
                b'<' if object.get(position + 1) == Some(&b'<') => {
                    out.extend_from_slice(b"<<");
                    position += 2;
                }
                b'<' => {
                    let end = position + parse::find(&object[position..], b">")?;
                    let encrypted = self.encrypt(&unhex(&object[position + 1..end]))?;
                    hex_string(&mut out, &encrypted);
                    position = end + 1;
                }
                b'%' => {
                    while let Some(&byte) = object.get(position) {
                        if matches!(byte, b'\r' | b'\n') {
                            break;
                        }
                        out.push(byte);
                        position += 1;
                    }
                }
                _ => {
                    out.push(byte);
                    position += 1;
                }
            }
        }
        Some(out)
    }
}

/// A password as the security handler takes it (ISO 32000-2, §7.6.4.3.3): prepared with
/// SASLprep, as UTF-8, at most 127 bytes of it; the error names the password (`which`) and why
/// it cannot be used, without showing any of it.
fn prepared(password: &str, which: &str) -> Result<Vec<u8>, PdfError> {
    let mut bytes = saslprep(password)
        .map_err(|reason| PdfError::Write(format!("the {which} password cannot be used: {reason}")))?
        .into_bytes();
    if bytes.is_empty() && !password.is_empty() {
        return Err(PdfError::Write(format!(
            "the {which} password cannot be used: it has only characters that SASLprep (RFC 4013) \
             removes, such as soft hyphens and zero-width spaces"
        )));
    }
    bytes.truncate(127);
    Ok(bytes)
}

/// A password prepared with SASLprep (RFC 4013), the profile of stringprep (RFC 3454) that PDF
/// 2.0 asks for: spaces of other kinds become the ASCII space, characters such as the soft
/// hyphen go, the rest is normalized to NFKC, and characters that a password may not contain
/// are refused. As for a query, characters that Unicode 3.2 had not yet assigned (such as
/// emoji) are allowed: a viewer that prepares the typed password keeps them the same way.
fn saslprep(password: &str) -> Result<String, &'static str> {
    use stringprep::tables;
    use unicode_normalization::UnicodeNormalization as _;

    let mapped = password
        .chars()
        .filter(|&c| !tables::commonly_mapped_to_nothing(c))
        .map(|c| {
            if tables::non_ascii_space_character(c) {
                ' '
            } else {
                c
            }
        });
    let normalized: String = mapped.nfkc().collect();
    let prohibited = |c: char| {
        tables::non_ascii_space_character(c)
            || tables::ascii_control_character(c)
            || tables::non_ascii_control_character(c)
            || tables::private_use(c)
            || tables::non_character_code_point(c)
            || tables::surrogate_code(c)
            || tables::inappropriate_for_plain_text(c)
            || tables::inappropriate_for_canonical_representation(c)
            || tables::change_display_properties_or_deprecated(c)
            || tables::tagging_character(c)
    };
    if normalized.chars().any(prohibited) {
        return Err(
            "it contains a character that SASLprep (RFC 4013) does not allow in \
                    passwords, such as a control character, a private-use character or a \
                    direction mark",
        );
    }
    // Right-to-left text: no letters written left to right with it, and right-to-left
    // characters at both ends (RFC 3454, §6).
    if normalized.chars().any(tables::bidi_r_or_al)
        && (normalized.chars().any(tables::bidi_l)
            || !normalized.chars().next().is_some_and(tables::bidi_r_or_al)
            || !normalized.chars().next_back().is_some_and(tables::bidi_r_or_al))
    {
        return Err(
            "it mixes right-to-left letters with left-to-right ones, or does not start \
                    and end with a right-to-left character, which SASLprep (RFC 4013) does not \
                    allow",
        );
    }
    Ok(normalized)
}

/// Algorithm 2.B of ISO 32000-2: the hash of a password with a salt (and, for the owner
/// password, the 48 bytes of `U`).
fn hash(password: &[u8], salt: &[u8; 8], user_key: &[u8]) -> [u8; 32] {
    let mut k: Vec<u8> = Sha256::new()
        .chain_update(password)
        .chain_update(salt)
        .chain_update(user_key)
        .finalize()
        .to_vec();
    let mut round = 0_u32;
    loop {
        let mut k1 = Vec::with_capacity(64 * (password.len() + k.len() + user_key.len()));
        for _ in 0..64 {
            k1.extend_from_slice(password);
            k1.extend_from_slice(&k);
            k1.extend_from_slice(user_key);
        }
        // 64 repetitions make a multiple of the block size: no padding.
        let e = cbc::Encryptor::<Aes128>::new_from_slices(&k[..16], &k[16..32])
            .expect("a key and an initialization vector of 16 bytes")
            .encrypt_padded_vec::<NoPadding>(&k1);
        // The first 16 bytes as a number modulo 3: 256 is 1 modulo 3, so the sum of the bytes
        // has the same remainder.
        let remainder = e[..16].iter().map(|&byte| u32::from(byte)).sum::<u32>() % 3;
        k = match remainder {
            0 => Sha256::digest(&e).to_vec(),
            1 => Sha384::digest(&e).to_vec(),
            _ => Sha512::digest(&e).to_vec(),
        };
        round += 1;
        if round >= 64 && u32::from(*e.last().expect("not empty")) <= round - 32 {
            break;
        }
    }
    k[..32].try_into().expect("32 bytes")
}

/// The file key encrypted with an intermediate key, for `UE` and `OE`: AES-256 in CBC mode
/// without padding and with an initialization vector of zeros.
fn wrap(intermediate: &[u8; 32], key: &[u8; 32]) -> Vec<u8> {
    cbc::Encryptor::<Aes256>::new(&(*intermediate).into(), &[0; 16].into())
        .encrypt_padded_vec::<NoPadding>(key)
}

/// The bytes of a literal string, between its parentheses (ISO 32000-2, §7.3.4.2).
pub(crate) fn literal(string: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(string.len());
    let mut position = 0;
    while let Some(&byte) = string.get(position) {
        position += 1;
        match byte {
            b'\\' => {
                let Some(&escaped) = string.get(position) else {
                    break;
                };
                position += 1;
                match escaped {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0C),
                    b'0'..=b'7' => {
                        let mut value = u32::from(escaped - b'0');
                        for _ in 0..2 {
                            match string.get(position) {
                                Some(&digit @ b'0'..=b'7') => {
                                    value = value * 8 + u32::from(digit - b'0');
                                    position += 1;
                                }
                                _ => break,
                            }
                        }
                        // High-order overflow is ignored.
                        out.push(value as u8);
                    }
                    // A backslash at the end of a line continues the string on the next.
                    b'\r' => {
                        if string.get(position) == Some(&b'\n') {
                            position += 1;
                        }
                    }
                    b'\n' => {}
                    other => out.push(other),
                }
            }
            // An end of line in the string is a line feed, however it is written.
            b'\r' => {
                if string.get(position) == Some(&b'\n') {
                    position += 1;
                }
                out.push(b'\n');
            }
            other => out.push(other),
        }
    }
    out
}

/// The bytes of a hexadecimal string, between its angle brackets; a missing last digit is 0.
pub(crate) fn unhex(string: &[u8]) -> Vec<u8> {
    let digits: Vec<u8> = string
        .iter()
        .filter_map(|&byte| (byte as char).to_digit(16))
        .map(|digit| digit as u8)
        .collect();
    digits
        .chunks(2)
        .map(|pair| pair[0] << 4 | pair.get(1).copied().unwrap_or(0))
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

fn hex_string(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'<');
    out.extend_from_slice(hex(bytes).as_bytes());
    out.push(b'>');
}

/// The file key of a PDF encrypted with AES-256 (`/V 5`, `/R 6`) from its encryption dictionary
/// and a password, user or owner (Algorithm 2.A of ISO 32000-2), with whether it is the owner's;
/// `None` for a wrong password or another kind of encryption.
pub(crate) fn unlock(dictionary: &str, password: &str) -> Option<([u8; 32], bool)> {
    let entry = |key: &str| parse::entry(dictionary, key).map(str::trim);
    if entry("/V")? != "5" || entry("/R")? != "6" || entry("/Filter")? != "/Standard" {
        return None;
    }
    let value = |key: &str| -> Option<Vec<u8>> {
        let text = entry(key)?;
        Some(if text.starts_with('(') {
            literal(text.get(1..text.len() - 1)?.as_bytes())
        } else {
            unhex(text.trim_matches(['<', '>']).as_bytes())
        })
    };
    let (o, u, oe, ue) = (value("/O")?, value("/U")?, value("/OE")?, value("/UE")?);
    if o.len() < 48 || u.len() < 48 || oe.len() != 32 || ue.len() != 32 {
        return None;
    }
    // Prepared as for encrypting; a password that SASLprep refuses is none of the PDF's.
    let password = &prepared(password, "given").ok()?[..];
    let salt = |bytes: &[u8]| -> [u8; 8] { bytes.try_into().expect("8 bytes") };
    let (intermediate, encrypted, owner) = if hash(password, &salt(&o[32..40]), &u[..48]) == o[..32] {
        (hash(password, &salt(&o[40..48]), &u[..48]), oe, true)
    } else if hash(password, &salt(&u[32..40]), &[]) == u[..32] {
        (hash(password, &salt(&u[40..48]), &[]), ue, false)
    } else {
        return None;
    };
    let key: [u8; 32] = cbc::Decryptor::<Aes256>::new(&intermediate.into(), &[0; 16].into())
        .decrypt_padded_vec::<NoPadding>(&encrypted)
        .ok()?
        .try_into()
        .ok()?;
    Some((key, owner))
}

/// Data encrypted with a file key (an initialization vector, then AES-256 in CBC mode with
/// PKCS #7 padding), decrypted; `None` if it is not.
pub(crate) fn decrypt(key: &[u8; 32], data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 32 || !data.len().is_multiple_of(16) {
        return None;
    }
    cbc::Decryptor::<Aes256>::new(key.into(), data[..16].try_into().ok()?)
        .decrypt_padded_vec::<Pkcs7>(&data[16..])
        .ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use aes::cipher::BlockCipherDecrypt;

    use super::*;

    /// The file key of an encrypted PDF from its encryption dictionary and a password, user or
    /// owner (Algorithm 2.A), with whether it is the owner's; `None` for a wrong password.
    /// Checks `Perms` against `P` too.
    pub(crate) fn file_key(dictionary: &str, password: &str) -> Option<([u8; 32], bool)> {
        let unlocked = unlock(dictionary, password)?;
        let p: i32 = parse::entry(dictionary, "/P")
            .expect("P")
            .trim()
            .parse()
            .expect("a number");
        let perms = unhex(
            parse::entry(dictionary, "/Perms")
                .expect("Perms")
                .trim()
                .trim_matches(['<', '>'])
                .as_bytes(),
        );
        let mut array = <[u8; 16]>::try_from(perms).expect("16 bytes").into();
        Aes256::new(&unlocked.0.into()).decrypt_block(&mut array);
        let block: [u8; 16] = array.into();
        assert_eq!(block[..4], p.to_le_bytes(), "Perms holds P");
        assert_eq!(&block[8..12], b"Tadb");
        Some(unlocked)
    }

    /// The bytes of a literal or hexadecimal string, with its delimiters.
    pub(crate) fn decode(string: &[u8]) -> Vec<u8> {
        match string {
            [b'(', inner @ .., b')'] => literal(inner),
            [b'<', inner @ .., b'>'] => unhex(inner),
            _ => panic!("not a string"),
        }
    }

    /// Data encrypted with the file key, decrypted.
    pub(crate) fn decrypt(key: &[u8; 32], data: &[u8]) -> Vec<u8> {
        super::decrypt(key, data).expect("padded")
    }

    /// The encryption dictionary that qpdf 12.4.2 wrote for
    /// `qpdf --encrypt --user-password=user --owner-password=owner --bits=256 --`, and the file
    /// key that `qpdf --show-encryption-key` showed for it.
    #[test]
    fn unlocks_the_key_as_qpdf_does() {
        let dictionary = "<</CF<</StdCF<</AuthEvent/DocOpen/CFM/AESV3/Length 32>>>>/Filter/Standard/Length 256\
            /O<94ddd6d0a5a10aed97f68f8c3c656785e8b9e42dcd7ee99b9e4c095aacb886bc7a7c790908ff84e43321ceb65b1aabbd>\
            /OE<b1eb3c7598422b0dc24daff05c6d8a544a9c9d5ffb8435adbaa48a03bd364c6d>/P -4\
            /Perms<26603a944b3d42818734650496c91460>/R 6/StmF/StdCF/StrF/StdCF\
            /U<e64ef3b53f76d13590eb0ae22920831f4a0c15226828ebec162851f4ff2ff9c14427dd377aa9c5eba2923827ee75349d>\
            /UE<972a6afe4e3dc236bb5b179b57ff16932bdf06846ce6255a8f3a7f13cff4d457>/V 5>>";
        let key: [u8; 32] = unhex(b"2b2e597f904ed597b9190dd975bce47985f488287b1b184987172eb54a911e4e")
            .try_into()
            .expect("32 bytes");
        assert_eq!(file_key(dictionary, "user"), Some((key, false)));
        assert_eq!(file_key(dictionary, "owner"), Some((key, true)));
        assert_eq!(file_key(dictionary, "User"), None);
    }

    #[test]
    fn reads_literal_strings() {
        assert_eq!(literal(b"a\\(b\\)c\\\\"), b"a(b)c\\");
        assert_eq!(literal(b"\\n\\r\\t\\b\\f"), b"\n\r\t\x08\x0c");
        assert_eq!(literal(b"\\101\\0612\\7"), b"A12\x07");
        assert_eq!(literal(b"line\\\r\nnext\r\nend\rx"), b"linenext\nend\nx");
        assert_eq!(literal(b"\\q"), b"q");
        assert_eq!(unhex(b"48 65 6c6C 7"), b"Hell\x70");
    }

    #[test]
    fn sets_the_bits_of_the_permissions() {
        let p = |permissions: &[Permission]| {
            Encryption::new()
                .permissions(permissions.iter().copied())
                .p()
                .cast_signed()
        };
        assert_eq!(Encryption::new().p().cast_signed(), -4, "everything");
        assert_eq!(p(&[]), -3392, "only extraction for accessibility");
        assert_eq!(p(&[Permission::PrintLowQuality]), -3388);
        assert_eq!(p(&[Permission::Print]), -3388 + (1 << 11));
        assert_eq!(
            p(&[Permission::Copy, Permission::FillForms]),
            -3392 + (1 << 4) + (1 << 8)
        );
        for permission in Permission::ALL {
            assert_eq!(Permission::from_name(permission.name()), Some(permission));
        }
        assert_eq!(Permission::from_name("everything"), None);
    }

    #[test]
    fn unlocks_the_key_with_either_password() {
        let encryption = Encryption::new()
            .user_password("Benutzer ä")
            .owner_password("owner")
            .seed([7; 32]);
        let encryptor = Encryptor::new(&encryption).expect("encryptor");
        let dictionary = encryptor.dictionary();
        assert_eq!(file_key(dictionary, "Benutzer ä"), Some((encryptor.key, false)));
        assert_eq!(file_key(dictionary, "owner"), Some((encryptor.key, true)));
        assert_eq!(file_key(dictionary, "wrong"), None);
        assert_eq!(file_key(dictionary, ""), None);
        // The same seed, the same dictionary.
        assert_eq!(
            Encryptor::new(&encryption).expect("encryptor").dictionary(),
            dictionary
        );

        // Without a user password, the empty one opens the file; the owner password is random.
        let encryptor = Encryptor::new(&Encryption::new().owner_password("owner")).expect("encryptor");
        assert_eq!(file_key(encryptor.dictionary(), ""), Some((encryptor.key, false)));
        assert_eq!(
            file_key(encryptor.dictionary(), "owner"),
            Some((encryptor.key, true))
        );
        let encryptor = Encryptor::new(&Encryption::new().user_password("user")).expect("encryptor");
        assert_eq!(
            file_key(encryptor.dictionary(), "user"),
            Some((encryptor.key, false))
        );
        assert_eq!(file_key(encryptor.dictionary(), ""), None);

        assert!(Encryptor::new(&Encryption::new()).is_err());
        assert!(Encryptor::new(&Encryption::new().user_password("").owner_password("")).is_err());
    }

    #[test]
    fn encrypts_strings_and_data() {
        let mut encryptor =
            Encryptor::new(&Encryption::new().user_password("user").seed([1; 32])).expect("encryptor");
        let data = b"BT /F1 12 Tf (Rechnung) Tj ET".repeat(3);
        let encrypted = encryptor.encrypt(&data).expect("encrypted");
        assert_eq!(encrypted.len(), 16 + (data.len() / 16 + 1) * 16);
        assert_eq!(decrypt(&encryptor.key, &encrypted), data);
        // A new initialization vector every time.
        assert_ne!(encryptor.encrypt(&data).expect("encrypted"), encrypted);
        let empty = encryptor.encrypt(b"").expect("encrypted");
        assert_eq!(empty.len(), 32);
        assert_eq!(decrypt(&encryptor.key, &empty), b"");

        let dictionary = b"<</Type/EmbeddedFile/Params<</ModDate(D:2026\\)x)/CheckSum<0102>>>/Length 3>>";
        let encrypted = encryptor.encrypt_strings(dictionary).expect("strings end");
        let text = String::from_utf8(encrypted).expect("text");
        assert!(
            text.starts_with("<</Type/EmbeddedFile/Params<</ModDate<"),
            "{text}"
        );
        let params = parse::entry(&text, "/Params").expect("Params");
        let string = |key| {
            unhex(
                parse::entry(params, key)
                    .expect(key)
                    .trim()
                    .trim_matches(['<', '>'])
                    .as_bytes(),
            )
        };
        assert_eq!(decrypt(&encryptor.key, &string("/ModDate")), b"D:2026)x");
        assert_eq!(decrypt(&encryptor.key, &string("/CheckSum")), [1, 2]);
        assert_eq!(parse::entry(&text, "/Length"), Some(" 3"));
        assert_eq!(encryptor.encrypt_strings(b"<</T(open"), None);
    }

    #[test]
    fn prepares_passwords_with_saslprep() {
        let prepared = |password: &str| saslprep(password).map_err(|_| ());
        assert_eq!(prepared("open sesame").as_deref(), Ok("open sesame"));
        // Composed and decomposed umlauts are the same password.
        assert_eq!(prepared("Pa\u{308}sswo\u{308}rd").as_deref(), Ok("Pässwörd"));
        assert_eq!(prepared("Pässwörd").as_deref(), Ok("Pässwörd"));
        // Other spaces are the ASCII space; soft hyphens and zero-width spaces go.
        assert_eq!(prepared("a\u{a0}b\u{3000}c").as_deref(), Ok("a b c"));
        assert_eq!(prepared("pass\u{ad}wo\u{200b}rd").as_deref(), Ok("password"));
        // NFKC: the ligature ﬁ and the full-width A.
        assert_eq!(prepared("\u{fb01}\u{ff21}").as_deref(), Ok("fiA"));
        // The examples of RFC 4013, §3.
        assert_eq!(prepared("I\u{ad}X").as_deref(), Ok("IX"));
        assert_eq!(prepared("\u{aa}").as_deref(), Ok("a"));
        assert_eq!(prepared("\u{2168}").as_deref(), Ok("IX"));
        assert!(prepared("\u{7}").is_err());
        assert!(prepared("\u{627}1").is_err());
        // Right-to-left passwords, and emoji, which Unicode 3.2 did not have.
        assert_eq!(prepared("كلمة السر").as_deref(), Ok("كلمة السر"));
        assert_eq!(prepared("\u{627}1\u{628}").as_deref(), Ok("\u{627}1\u{628}"));
        assert!(prepared("كلمةabc").is_err());
        assert_eq!(prepared("geheim 🙂").as_deref(), Ok("geheim 🙂"));
        // Private use, tabs and direction marks are refused.
        assert!(prepared("\u{e000}").is_err());
        assert!(prepared("a\tb").is_err());
        assert!(prepared("a\u{200e}b").is_err());

        // 127 bytes at most, after the preparation.
        let long = "ä".repeat(100);
        assert_eq!(super::prepared(&long, "user").expect("usable").len(), 127);
        let error = super::prepared("geheim\u{7}", "owner")
            .expect_err("refused")
            .to_string();
        assert!(error.contains("the owner password cannot be used"), "{error}");
        assert!(!error.contains("geheim"), "{error}");
        assert!(super::prepared("\u{ad}", "user").is_err());
        assert!(
            Encryptor::new(&Encryption::new().user_password("a\u{1}b")).is_err(),
            "a control character"
        );
        // The prepared password opens the file, however it was written.
        let encryptor =
            Encryptor::new(&Encryption::new().user_password("Pa\u{308}ss\u{a0}1")).expect("encryptor");
        assert_eq!(
            file_key(encryptor.dictionary(), "Päss 1"),
            Some((encryptor.key, false))
        );
    }

    #[test]
    fn hides_the_passwords() {
        let encryption = Encryption::new().user_password("secret").owner_password("hidden");
        let debug = format!("{encryption:?}");
        assert!(!debug.contains("secret") && !debug.contains("hidden"), "{debug}");
    }
}
