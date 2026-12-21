//! Document-level operations PDFium cannot write, done on the saved bytes with
//! lopdf: password encryption, scrubbing hidden data, and digital signatures
//! (signed with a certificate from the Windows certificate store).

use std::collections::BTreeMap;
use std::sync::Arc;

use lopdf::encryption::crypt_filters::{Aes128CryptFilter, Aes256CryptFilter, CryptFilter};
use lopdf::{
    Dictionary, Document, EncryptionState, EncryptionVersion, IncrementalDocument, Object, ObjectId, Permissions, Stream,
    StringFormat,
};

type SResult<T> = Result<T, String>;

fn e<E: std::fmt::Display>(err: E) -> String {
    err.to_string()
}

fn load(bytes: &[u8]) -> SResult<Document> {
    let doc = Document::load_mem(bytes).map_err(|err| format!("Cannot parse PDF: {err}"))?;
    if doc.is_encrypted() {
        return Err("The document is encrypted".into());
    }
    Ok(doc)
}

fn save(doc: &mut Document) -> SResult<Vec<u8>> {
    let mut out = Vec::new();
    doc.save_to(&mut out).map_err(e)?;
    Ok(out)
}

// ------------------------------------------------------------- encryption

/// Nitro's "Printing allowed" choices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrintLevel {
    None,
    LowResolution,
    HighResolution,
}

/// Nitro's "Changes allowed" choices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeLevel {
    None,
    /// Inserting, deleting and rotating pages.
    Pages,
    /// Filling in form fields and signing.
    FillSign,
    /// Commenting, filling in form fields and signing.
    CommentFillSign,
    /// Any except extracting pages.
    AnyExceptExtract,
}

#[derive(Clone, Debug)]
pub struct Protection {
    /// Needed to open the file; empty means anyone can open it.
    pub user_password: String,
    /// Needed to change permissions; must not be empty.
    pub owner_password: String,
    pub print: PrintLevel,
    pub changes: ChangeLevel,
    pub allow_copy: bool,
    /// Text access for screen readers.
    pub allow_accessibility: bool,
    /// 256-bit AES (Acrobat X and later); otherwise 128-bit AES (Acrobat 7).
    pub aes256: bool,
    /// Off: "All document contents except metadata", so search engines can
    /// still read the metadata.
    pub encrypt_metadata: bool,
}

impl Protection {
    pub fn permissions(&self) -> Permissions {
        let mut perms = Permissions::empty();
        match self.print {
            PrintLevel::None => {}
            PrintLevel::LowResolution => perms |= Permissions::PRINTABLE,
            PrintLevel::HighResolution => perms |= Permissions::PRINTABLE | Permissions::PRINTABLE_IN_HIGH_QUALITY,
        }
        perms |= match self.changes {
            ChangeLevel::None => Permissions::empty(),
            ChangeLevel::Pages => Permissions::ASSEMBLABLE,
            ChangeLevel::FillSign => Permissions::FILLABLE,
            ChangeLevel::CommentFillSign => Permissions::ANNOTABLE | Permissions::FILLABLE,
            ChangeLevel::AnyExceptExtract => Permissions::MODIFIABLE | Permissions::ANNOTABLE | Permissions::FILLABLE | Permissions::ASSEMBLABLE,
        };
        if self.allow_copy {
            perms |= Permissions::COPYABLE;
        }
        if self.allow_accessibility {
            perms |= Permissions::COPYABLE_FOR_ACCESSIBILITY;
        }
        perms
    }
}

/// Encrypts with the standard security handler: AES-256 (revision 6) or
/// AES-128 (revision 4).
pub fn encrypt(bytes: &[u8], p: &Protection) -> SResult<Vec<u8>> {
    if p.owner_password.is_empty() {
        return Err("An owner (permissions) password is required".into());
    }
    let mut doc = load(bytes)?;
    ensure_id(&mut doc, bytes);
    let perms = p.permissions();
    let key = random_key();
    let version = if p.aes256 {
        let filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
        EncryptionVersion::V5 {
            encrypt_metadata: p.encrypt_metadata,
            crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), filter)]),
            file_encryption_key: &key,
            stream_filter: b"StdCF".to_vec(),
            string_filter: b"StdCF".to_vec(),
            owner_password: &p.owner_password,
            user_password: &p.user_password,
            permissions: perms,
        }
    } else {
        let filter: Arc<dyn CryptFilter> = Arc::new(Aes128CryptFilter);
        EncryptionVersion::V4 {
            document: &doc,
            encrypt_metadata: p.encrypt_metadata,
            crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), filter)]),
            stream_filter: b"StdCF".to_vec(),
            string_filter: b"StdCF".to_vec(),
            owner_password: &p.owner_password,
            user_password: &p.user_password,
            permissions: perms,
        }
    };
    let state = EncryptionState::try_from(version).map_err(e)?;
    doc.encrypt(&state).map_err(e)?;
    save(&mut doc)
}

/// 32 bytes for the AES-256 file key: SHA-256 over the OS-seeded hasher keys and the clock.
fn random_key() -> [u8; 32] {
    use sha2::{Digest, Sha256};
    use std::hash::{BuildHasher, Hasher};
    let mut h = Sha256::new();
    for _ in 0..4 {
        let mut s = std::collections::hash_map::RandomState::new().build_hasher();
        s.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
        h.update(s.finish().to_le_bytes());
    }
    h.finalize().into()
}

/// The key derivation needs a document /ID; PDFium output may lack one.
fn ensure_id(doc: &mut Document, seed: &[u8]) {
    if doc.trailer.get(b"ID").is_ok() {
        return;
    }
    use std::hash::{Hash, Hasher};
    let mut id = Vec::with_capacity(16);
    for salt in 0u8..2 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (salt, seed, std::time::SystemTime::now()).hash(&mut h);
        id.extend_from_slice(&h.finish().to_be_bytes());
    }
    let s = Object::String(id, StringFormat::Hexadecimal);
    doc.trailer.set("ID", Object::Array(vec![s.clone(), s]));
}

// --------------------------------------------------------------- sanitise

/// Removes hidden information, like Nitro's `sanitise_redacted_document`:
/// the Info dictionary, XMP metadata, private application data, and every
/// object no longer reachable (e.g. content replaced by redaction).
pub fn sanitize(bytes: &[u8]) -> SResult<Vec<u8>> {
    clean(bytes, Clean::Metadata)
}

/// How much `clean` removes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clean {
    /// Only objects no longer referenced (old content replaced by redaction).
    Unreferenced,
    /// Plus the Info dictionary, XMP metadata and private application data.
    Metadata,
    /// Nitro's "Remove hidden information": also comments and markups, links,
    /// actions and JavaScript, form fields, bookmarks, file attachments,
    /// thumbnails, structure tags and optional-content (layer) settings.
    Everything,
}

pub fn clean(bytes: &[u8], level: Clean) -> SResult<Vec<u8>> {
    let mut doc = load(bytes)?;
    if level != Clean::Unreferenced {
        doc.trailer.remove(b"Info");
    }
    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        let Ok(Object::Dictionary(d)) = doc.get_object_mut(id) else { continue };
        let catalog = d.has_type(b"Catalog");
        let page = d.has_type(b"Page");
        if level != Clean::Unreferenced && (catalog || page || d.has_type(b"Pages")) {
            d.remove(b"Metadata");
            d.remove(b"PieceInfo");
        }
        if level == Clean::Everything {
            if catalog {
                for k in [&b"Outlines"[..], b"Names", b"OpenAction", b"AA", b"AcroForm", b"StructTreeRoot", b"MarkInfo", b"OCProperties"] {
                    d.remove(k);
                }
            }
            if page {
                for k in [&b"Annots"[..], b"Thumb", b"AA", b"StructParents"] {
                    d.remove(k);
                }
            }
        }
    }
    doc.prune_objects();
    save(&mut doc)
}

// ------------------------------------------------------------- signatures

/// Bytes reserved for the PKCS#7 blob (hex-encoded in the file at twice this);
/// room for a certificate chain plus an RFC 3161 timestamp token.
const SIG_CAPACITY: usize = 20_000;
const BYTE_RANGE_PLACEHOLDER: i64 = 9_999_999_999;

#[derive(Clone, Debug)]
pub struct SignRequest {
    /// Zero-based page and PDF-space rect (left, bottom, right, top) of the
    /// visible signature; a zero-size rect makes it invisible.
    pub page: usize,
    pub rect: [f32; 4],
    pub signer_name: String,
    pub reason: String,
    pub location: String,
    /// Protect › Certify: a certification signature allowing only these
    /// later changes (DocMDP P: 1 none, 2 form filling and signing,
    /// 3 also comments). Must be the document's first signature.
    pub certify: Option<u8>,
}

/// Adds a signature field and signs the document. `sign` receives the bytes
/// covered by /ByteRange and returns a detached PKCS#7 (CMS) signature.
/// The signature is appended as an incremental update, so `bytes` stays an
/// untouched prefix of the result and earlier signatures remain valid.
pub fn sign(bytes: &[u8], req: &SignRequest, sign: impl FnOnce(&[u8]) -> SResult<Vec<u8>>) -> SResult<Vec<u8>> {
    let prev = load(bytes)?;
    let page_id = *prev
        .get_pages()
        .get(&(req.page as u32 + 1))
        .ok_or_else(|| format!("No page {}", req.page + 1))?;
    let n_fields = count_sig_fields(&prev);
    if req.certify.is_some() && n_fields > 0 {
        return Err("A certification signature must be the first signature in the document".into());
    }
    let root_id = prev.trailer.get(b"Root").and_then(Object::as_reference).map_err(e)?;
    let mut inc = IncrementalDocument::create_from(bytes.to_vec(), prev);

    let now = pdf_date();
    let mut sig = Dictionary::new();
    sig.set("Type", Object::Name(b"Sig".to_vec()));
    sig.set("Filter", Object::Name(b"Adobe.PPKLite".to_vec()));
    sig.set("SubFilter", Object::Name(b"adbe.pkcs7.detached".to_vec()));
    sig.set(
        "ByteRange",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(BYTE_RANGE_PLACEHOLDER),
            Object::Integer(BYTE_RANGE_PLACEHOLDER),
            Object::Integer(BYTE_RANGE_PLACEHOLDER),
        ]),
    );
    sig.set("Contents", Object::String(vec![0; SIG_CAPACITY], StringFormat::Hexadecimal));
    sig.set("M", Object::string_literal(now.clone()));
    sig.set("Name", Object::string_literal(req.signer_name.clone()));
    if !req.reason.is_empty() {
        sig.set("Reason", Object::string_literal(req.reason.clone()));
    }
    if !req.location.is_empty() {
        sig.set("Location", Object::string_literal(req.location.clone()));
    }
    if let Some(p) = req.certify {
        let mut params = Dictionary::new();
        params.set("Type", Object::Name(b"TransformParams".to_vec()));
        params.set("P", Object::Integer(p.clamp(1, 3) as i64));
        params.set("V", Object::Name(b"1.2".to_vec()));
        let mut r = Dictionary::new();
        r.set("Type", Object::Name(b"SigRef".to_vec()));
        r.set("TransformMethod", Object::Name(b"DocMDP".to_vec()));
        r.set("TransformParams", Object::Dictionary(params));
        sig.set("Reference", Object::Array(vec![Object::Dictionary(r)]));
    }
    let sig_id = inc.new_document.add_object(sig);

    let [l, b, r, t] = req.rect;
    let (w, h) = ((r - l).abs(), (t - b).abs());
    let mut widget = Dictionary::new();
    widget.set("Type", Object::Name(b"Annot".to_vec()));
    widget.set("Subtype", Object::Name(b"Widget".to_vec()));
    widget.set("FT", Object::Name(b"Sig".to_vec()));
    widget.set("T", Object::string_literal(format!("Signature{}", n_fields + 1)));
    widget.set("F", Object::Integer(132)); // Print | Locked
    widget.set("P", Object::Reference(page_id));
    widget.set("V", Object::Reference(sig_id));
    widget.set("Rect", Object::Array([l, b, r, t].into_iter().map(Object::Real).collect()));
    if w > 1.0 && h > 1.0 {
        let ap = appearance(w, h, req, &now);
        let ap_id = inc.new_document.add_object(ap);
        let mut aps = Dictionary::new();
        aps.set("N", Object::Reference(ap_id));
        widget.set("AP", Object::Dictionary(aps));
    }
    let widget_id = inc.new_document.add_object(widget);

    push_to_array(&mut inc, page_id, b"Annots", Object::Reference(widget_id))?;
    inc.opt_clone_object_to_new_document(root_id).map_err(e)?;
    if req.certify.is_some() {
        let mut perms = Dictionary::new();
        perms.set("DocMDP", Object::Reference(sig_id));
        inc.new_document.get_dictionary_mut(root_id).map_err(e)?.set("Perms", Object::Dictionary(perms));
    }
    let form_id = match inc.new_document.get_dictionary(root_id).map_err(e)?.get(b"AcroForm") {
        Ok(Object::Reference(id)) => *id,
        Ok(Object::Dictionary(d)) => {
            let d = d.clone();
            let id = inc.new_document.add_object(d);
            inc.new_document.get_dictionary_mut(root_id).map_err(e)?.set("AcroForm", Object::Reference(id));
            id
        }
        _ => {
            let id = inc.new_document.add_object(Dictionary::new());
            inc.new_document.get_dictionary_mut(root_id).map_err(e)?.set("AcroForm", Object::Reference(id));
            id
        }
    };
    push_to_array(&mut inc, form_id, b"Fields", Object::Reference(widget_id))?;
    inc.new_document.get_dictionary_mut(form_id).map_err(e)?.set("SigFlags", Object::Integer(3));

    let mut out = Vec::new();
    inc.save_to(&mut out).map_err(e)?;
    if !out.starts_with(bytes) {
        return Err("Incremental save did not preserve the original bytes".into());
    }
    let (start, end) = find_contents_placeholder(&out, bytes.len())?;
    patch_byte_range(&mut out, bytes.len(), start, end)?;
    let mut signed = Vec::with_capacity(out.len() - (end - start));
    signed.extend_from_slice(&out[..start]);
    signed.extend_from_slice(&out[end..]);
    let blob = sign(&signed)?;
    if blob.len() > SIG_CAPACITY {
        return Err(format!("Signature is {} bytes, more than the {SIG_CAPACITY} reserved", blob.len()));
    }
    let hex: String = blob.iter().map(|b| format!("{b:02X}")).collect();
    out[start + 1..start + 1 + hex.len()].copy_from_slice(hex.as_bytes());
    Ok(out)
}

fn count_sig_fields(doc: &Document) -> usize {
    doc.objects
        .values()
        .filter(|o| o.as_dict().is_ok_and(|d| d.get(b"FT").ok().and_then(|f| f.as_name().ok()) == Some(b"Sig")))
        .count()
}

/// Appends to an array entry of a dictionary object, following an indirect
/// array; touched objects are copied into the incremental update first.
fn push_to_array(inc: &mut IncrementalDocument, owner: ObjectId, key: &[u8], item: Object) -> SResult<()> {
    inc.opt_clone_object_to_new_document(owner).map_err(e)?;
    let existing = inc.new_document.get_dictionary(owner).map_err(e)?.get(key).ok().cloned();
    match existing {
        Some(Object::Reference(arr)) => {
            inc.opt_clone_object_to_new_document(arr).map_err(e)?;
            inc.new_document.get_object_mut(arr).and_then(Object::as_array_mut).map_err(e)?.push(item);
        }
        Some(Object::Array(mut a)) => {
            a.push(item);
            inc.new_document.get_dictionary_mut(owner).map_err(e)?.set(key, Object::Array(a));
        }
        _ => inc.new_document.get_dictionary_mut(owner).map_err(e)?.set(key, Object::Array(vec![item])),
    }
    Ok(())
}

/// Visible signature box: light fill, border and three lines of Helvetica.
fn appearance(w: f32, h: f32, req: &SignRequest, date: &str) -> Stream {
    let size = (h / 4.2).clamp(5.0, 11.0);
    let lines = [
        format!("Digitally signed by {}", req.signer_name),
        format!("Date: {}", human_date(date)),
        if req.reason.is_empty() { String::new() } else { format!("Reason: {}", req.reason) },
    ];
    let mut ops = format!(
        "q 0.93 0.96 1 rg 0.2 0.35 0.7 RG 1 w 0.5 0.5 {:.2} {:.2} re B Q\nBT /Helv {size:.1} Tf 0.1 0.15 0.35 rg {:.2} {:.2} Td {:.1} TL\n",
        w - 1.0,
        h - 1.0,
        size * 0.5,
        h - size * 1.3,
        size * 1.2
    );
    for line in lines.iter().filter(|l| !l.is_empty()) {
        ops += &format!("({}) Tj T*\n", pdf_escape(line));
    }
    ops += "ET";
    let mut font = Dictionary::new();
    font.set("Type", Object::Name(b"Font".to_vec()));
    font.set("Subtype", Object::Name(b"Type1".to_vec()));
    font.set("BaseFont", Object::Name(b"Helvetica".to_vec()));
    font.set("Encoding", Object::Name(b"WinAnsiEncoding".to_vec()));
    let mut fonts = Dictionary::new();
    fonts.set("Helv", Object::Dictionary(font));
    let mut res = Dictionary::new();
    res.set("Font", Object::Dictionary(fonts));
    let mut d = Dictionary::new();
    d.set("Type", Object::Name(b"XObject".to_vec()));
    d.set("Subtype", Object::Name(b"Form".to_vec()));
    d.set("BBox", Object::Array(vec![Object::Real(0.0), Object::Real(0.0), Object::Real(w), Object::Real(h)]));
    d.set("Resources", Object::Dictionary(res));
    Stream::new(d, ops.into_bytes())
}

fn pdf_escape(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '(' | ')' | '\\' => format!("\\{c}"),
            c if c.is_ascii() && !c.is_ascii_control() => c.to_string(),
            _ => "?".into(),
        })
        .collect()
}

/// Locates `<000…>` reserved for /Contents at or after `from`; returns the
/// offsets of `<` and one past `>`.
fn find_contents_placeholder(out: &[u8], from: usize) -> SResult<(usize, usize)> {
    let hex_len = SIG_CAPACITY * 2;
    let mut i = from;
    while let Some(off) = out[i..].iter().position(|&c| c == b'<') {
        let s = i + off;
        let end = s + 1 + hex_len;
        if end < out.len() && out[end] == b'>' && out[s + 1..end].iter().all(|&c| c == b'0') {
            return Ok((s, end + 1));
        }
        i = s + 1;
    }
    Err("Signature placeholder not found in the saved file".into())
}

fn patch_byte_range(out: &mut [u8], from: usize, start: usize, end: usize) -> SResult<()> {
    let ph = BYTE_RANGE_PLACEHOLDER.to_string();
    let needle = format!("{ph} {ph} {ph}");
    let pos = from
        + out[from..]
            .windows(needle.len())
            .position(|w| w == needle.as_bytes())
            .ok_or("ByteRange placeholder not found in the saved file")?;
    let open = out[..pos].iter().rposition(|&c| c == b'[').ok_or("Malformed ByteRange")?;
    let close = pos + needle.len() + out[pos + needle.len()..].iter().position(|&c| c == b']').ok_or("Malformed ByteRange")?;
    let value = format!("[0 {} {} {}", start, end, out.len() - end);
    let width = close - open;
    if value.len() > width {
        return Err("ByteRange does not fit".into());
    }
    let padded = format!("{value:<width$}");
    out[open..close].copy_from_slice(padded.as_bytes());
    Ok(())
}

fn pdf_date() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, mo, d) = civil_from_days(secs.div_euclid(86_400));
    let t = secs.rem_euclid(86_400);
    format!("D:{y:04}{mo:02}{d:02}{:02}{:02}{:02}Z", t / 3600, t / 60 % 60, t % 60)
}

fn human_date(pdf: &str) -> String {
    let d = pdf.trim_start_matches("D:");
    if d.len() < 14 {
        return d.to_string();
    }
    format!("{}-{}-{} {}:{} UTC", &d[0..4], &d[4..6], &d[6..8], &d[8..10], &d[10..12])
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

// ------------------------------------------------- Windows certificate store

/// A signing certificate chosen from the user's personal ("MY") store.
#[cfg(windows)]
pub struct Certificate {
    store: windows::Win32::Security::Cryptography::HCERTSTORE,
    ctx: *mut windows::Win32::Security::Cryptography::CERT_CONTEXT,
    pub subject: String,
}

#[cfg(windows)]
impl Certificate {
    /// Shows the Windows certificate picker. `None` when cancelled.
    pub fn pick() -> SResult<Option<Self>> {
        use windows::core::w;
        use windows::Win32::Security::Cryptography::UI::CryptUIDlgSelectCertificateFromStore;
        use windows::Win32::Security::Cryptography::{CertCloseStore, CertOpenSystemStoreW};
        unsafe {
            let store = CertOpenSystemStoreW(None, w!("MY")).map_err(|err| err.message())?;
            let ctx = CryptUIDlgSelectCertificateFromStore(
                store,
                None,
                w!("Sign document"),
                w!("Choose the digital ID to sign with"),
                0,
                0,
                std::ptr::null(),
            );
            if ctx.is_null() {
                let _ = CertCloseStore(Some(store), 0);
                return Ok(None);
            }
            let subject = cert_name(ctx);
            Ok(Some(Self { store, ctx, subject }))
        }
    }

    /// The certificate (DER), e.g. to make yourself a recipient.
    pub fn der(&self) -> Vec<u8> {
        unsafe { std::slice::from_raw_parts((*self.ctx).pbCertEncoded, (*self.ctx).cbCertEncoded as usize).to_vec() }
    }

    /// Finds a certificate in the personal store whose subject contains `subject`.
    #[cfg(test)]
    pub fn find(subject: &str) -> SResult<Option<Self>> {
        use windows::core::{w, PCWSTR};
        use windows::Win32::Security::Cryptography::{
            CertFindCertificateInStore, CertOpenSystemStoreW, CERT_FIND_SUBJECT_STR, PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
        };
        let wide: Vec<u16> = subject.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let store = CertOpenSystemStoreW(None, w!("MY")).map_err(|err| err.message())?;
            let ctx = CertFindCertificateInStore(
                store,
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                0,
                CERT_FIND_SUBJECT_STR,
                Some(PCWSTR(wide.as_ptr()).0 as *const _),
                None,
            );
            if ctx.is_null() {
                return Ok(None);
            }
            Ok(Some(Self { store, ctx, subject: cert_name(ctx) }))
        }
    }

    /// Detached PKCS#7 signature over `data` with SHA-256, including the
    /// certificate. With `tsa`, an RFC 3161 timestamp from that server is
    /// embedded as an unsigned attribute (needs internet access).
    pub fn sign(&self, data: &[u8], tsa: Option<&str>) -> SResult<Vec<u8>> {
        let blob = self.sign_plain(data)?;
        match tsa {
            Some(url) if !url.trim().is_empty() => add_timestamp(&blob, url.trim()),
            _ => Ok(blob),
        }
    }

    fn sign_plain(&self, data: &[u8]) -> SResult<Vec<u8>> {
        use windows::core::PSTR;
        use windows::Win32::Security::Cryptography::{
            CryptSignMessage, CRYPT_ALGORITHM_IDENTIFIER, CRYPT_SIGN_MESSAGE_PARA, PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
        };
        let mut oid = *b"2.16.840.1.101.3.4.2.1\0"; // SHA-256
        let mut cert = self.ctx;
        let para = CRYPT_SIGN_MESSAGE_PARA {
            cbSize: std::mem::size_of::<CRYPT_SIGN_MESSAGE_PARA>() as u32,
            dwMsgEncodingType: X509_ASN_ENCODING.0 | PKCS_7_ASN_ENCODING.0,
            pSigningCert: self.ctx,
            HashAlgorithm: CRYPT_ALGORITHM_IDENTIFIER { pszObjId: PSTR(oid.as_mut_ptr()), ..Default::default() },
            cMsgCert: 1,
            rgpMsgCert: &mut cert,
            ..Default::default()
        };
        let ptrs = [data.as_ptr()];
        let lens = [data.len() as u32];
        let mut size = 0u32;
        unsafe {
            CryptSignMessage(&para, true, 1, Some(ptrs.as_ptr()), lens.as_ptr(), None, &mut size)
                .map_err(|err| format!("Signing failed: {}", err.message()))?;
            let mut blob = vec![0u8; size as usize];
            CryptSignMessage(&para, true, 1, Some(ptrs.as_ptr()), lens.as_ptr(), Some(blob.as_mut_ptr()), &mut size)
                .map_err(|err| format!("Signing failed: {}", err.message()))?;
            blob.truncate(size as usize);
            Ok(blob)
        }
    }
}

#[cfg(windows)]
impl Drop for Certificate {
    fn drop(&mut self) {
        use windows::Win32::Security::Cryptography::{CertCloseStore, CertFreeCertificateContext};
        unsafe {
            let _ = CertFreeCertificateContext(Some(self.ctx));
            let _ = CertCloseStore(Some(self.store), 0);
        }
    }
}

#[cfg(windows)]
const OID_SHA256: &[u8] = b"2.16.840.1.101.3.4.2.1\0";
#[cfg(windows)]
const OID_TIMESTAMP_TOKEN: &[u8] = b"1.2.840.113549.1.9.16.2.14\0";
/// DER encoding of OID 1.2.840.113549.1.9.16.2.14 (id-aa-timeStampToken).
const DER_TIMESTAMP_TOKEN: &[u8] = &[0x06, 0x0B, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x10, 0x02, 0x0E];

/// Requests an RFC 3161 timestamp over the signature value and adds it to
/// the signer info as an unsigned attribute.
#[cfg(windows)]
fn add_timestamp(blob: &[u8], url: &str) -> SResult<Vec<u8>> {
    use windows::core::{PCSTR, PCWSTR, PSTR};
    use windows::Win32::Security::Cryptography::{
        CryptEncodeObjectEx, CryptMemFree, CryptMsgClose, CryptMsgControl, CryptMsgGetParam, CryptMsgOpenToDecode,
        CryptMsgUpdate, CryptRetrieveTimeStamp, CMSG_CTRL_ADD_SIGNER_UNAUTH_ATTR, CMSG_CTRL_ADD_SIGNER_UNAUTH_ATTR_PARA,
        CMSG_ENCODED_MESSAGE, CMSG_ENCRYPTED_DIGEST, CRYPT_ATTRIBUTE, CRYPT_ENCODE_OBJECT_FLAGS, CRYPT_INTEGER_BLOB,
        CRYPT_TIMESTAMP_CONTEXT, CERT_QUERY_ENCODING_TYPE, PKCS_7_ASN_ENCODING, PKCS_ATTRIBUTE, X509_ASN_ENCODING,
    };
    let enc = X509_ASN_ENCODING.0 | PKCS_7_ASN_ENCODING.0;
    let fail = |what: &str, err: windows::core::Error| format!("Timestamp: {what} failed: {}", err.message());
    unsafe {
        let msg = CryptMsgOpenToDecode(enc, 0, 0, None, None, None);
        if msg.is_null() {
            return Err("Timestamp: decoding the signature failed".into());
        }
        let result = (|| -> SResult<Vec<u8>> {
            CryptMsgUpdate(msg, Some(blob), true).map_err(|err| fail("decode", err))?;
            let get = |param: u32| -> SResult<Vec<u8>> {
                let mut n = 0u32;
                CryptMsgGetParam(msg, param, 0, None, &mut n).map_err(|err| fail("read", err))?;
                let mut buf = vec![0u8; n as usize];
                CryptMsgGetParam(msg, param, 0, Some(buf.as_mut_ptr().cast()), &mut n).map_err(|err| fail("read", err))?;
                buf.truncate(n as usize);
                Ok(buf)
            };
            let digest = get(CMSG_ENCRYPTED_DIGEST)?;

            let url_w: Vec<u16> = url.encode_utf16().chain(Some(0)).collect();
            let mut ctx: *mut CRYPT_TIMESTAMP_CONTEXT = std::ptr::null_mut();
            CryptRetrieveTimeStamp(
                PCWSTR(url_w.as_ptr()),
                0,
                30_000,
                PCSTR(OID_SHA256.as_ptr()),
                None,
                &digest,
                &mut ctx,
                std::ptr::null_mut(),
                None,
            )
            .map_err(|err| fail(&format!("contacting {url}"), err))?;
            let token = std::slice::from_raw_parts((*ctx).pbEncoded, (*ctx).cbEncoded as usize).to_vec();
            CryptMemFree(Some(ctx as *const _));

            let mut oid = OID_TIMESTAMP_TOKEN.to_vec();
            let mut value = CRYPT_INTEGER_BLOB { cbData: token.len() as u32, pbData: token.as_ptr() as *mut u8 };
            let attr = CRYPT_ATTRIBUTE { pszObjId: PSTR(oid.as_mut_ptr()), cValue: 1, rgValue: &mut value };
            let mut n = 0u32;
            CryptEncodeObjectEx(CERT_QUERY_ENCODING_TYPE(enc), PKCS_ATTRIBUTE, (&attr as *const CRYPT_ATTRIBUTE).cast(), CRYPT_ENCODE_OBJECT_FLAGS(0), None, None, &mut n)
                .map_err(|err| fail("encode", err))?;
            let mut encoded = vec![0u8; n as usize];
            CryptEncodeObjectEx(
                CERT_QUERY_ENCODING_TYPE(enc),
                PKCS_ATTRIBUTE,
                (&attr as *const CRYPT_ATTRIBUTE).cast(),
                CRYPT_ENCODE_OBJECT_FLAGS(0),
                None,
                Some(encoded.as_mut_ptr().cast()),
                &mut n,
            )
            .map_err(|err| fail("encode", err))?;
            encoded.truncate(n as usize);

            let para = CMSG_CTRL_ADD_SIGNER_UNAUTH_ATTR_PARA {
                cbSize: std::mem::size_of::<CMSG_CTRL_ADD_SIGNER_UNAUTH_ATTR_PARA>() as u32,
                dwSignerIndex: 0,
                blob: CRYPT_INTEGER_BLOB { cbData: encoded.len() as u32, pbData: encoded.as_mut_ptr() },
            };
            CryptMsgControl(msg, 0, CMSG_CTRL_ADD_SIGNER_UNAUTH_ATTR, Some((&para as *const CMSG_CTRL_ADD_SIGNER_UNAUTH_ATTR_PARA).cast()))
                .map_err(|err| fail("attach", err))?;
            get(CMSG_ENCODED_MESSAGE)
        })();
        let _ = CryptMsgClose(Some(msg));
        result
    }
}

// ------------------------------------------------------------ verification

/// Result of checking one signature in a file.
#[derive(Clone, Debug, Default)]
pub struct SigCheck {
    pub field: String,
    pub signer: String,
    pub reason: String,
    pub date: String,
    /// The signed bytes are unchanged since signing.
    pub intact: bool,
    /// The signature covers the whole file (no later changes appended).
    pub covers_all: bool,
    /// The certificate chains to a root Windows trusts.
    pub trusted: bool,
    pub timestamped: bool,
    pub problem: Option<String>,
}

/// Checks every signature: digest and signature value, certificate trust,
/// whether the file was changed after signing, and timestamp presence.
#[cfg(any(windows, target_os = "macos"))]
pub fn verify(bytes: &[u8]) -> SResult<Vec<SigCheck>> {
    let doc = Document::load_mem(bytes).map_err(|err| format!("Cannot parse PDF: {err}"))?;
    let mut out = Vec::new();
    for obj in doc.objects.values() {
        let Ok(d) = obj.as_dict() else { continue };
        if d.get(b"FT").ok().and_then(|f| f.as_name().ok()) != Some(b"Sig") {
            continue;
        }
        let Some(sig) = d.get(b"V").ok().and_then(|v| doc.dereference(v).ok()).and_then(|(_, v)| v.as_dict().ok()) else {
            continue;
        };
        let text = |o: Option<&Object>| {
            o.and_then(|o| o.as_str().ok())
                .map(|s| lopdf::decode_text_string(&Object::String(s.to_vec(), StringFormat::Literal)).unwrap_or_default())
                .unwrap_or_default()
        };
        let mut c = SigCheck {
            field: text(d.get(b"T").ok()),
            signer: text(sig.get(b"Name").ok()),
            reason: text(sig.get(b"Reason").ok()),
            date: human_date(&text(sig.get(b"M").ok())),
            ..Default::default()
        };
        match check_one(bytes, sig) {
            Ok((signer, covers_all, trusted, timestamped)) => {
                c.intact = true;
                c.covers_all = covers_all;
                c.trusted = trusted;
                c.timestamped = timestamped;
                if !signer.is_empty() {
                    c.signer = signer;
                }
            }
            Err(p) => c.problem = Some(p),
        }
        out.push(c);
    }
    Ok(out)
}

/// (signer, covers whole file, trusted, timestamped) for one signature dictionary.
#[cfg(any(windows, target_os = "macos"))]
fn check_one(bytes: &[u8], sig: &Dictionary) -> SResult<(String, bool, bool, bool)> {
    let range: Vec<usize> = sig
        .get(b"ByteRange")
        .and_then(Object::as_array)
        .map_err(|_| "no /ByteRange".to_string())?
        .iter()
        .map(|o| o.as_i64().unwrap_or(-1).max(0) as usize)
        .collect();
    let [a, alen, b, blen] = range[..] else { return Err("malformed /ByteRange".into()) };
    if a + alen > bytes.len() || b + blen > bytes.len() {
        return Err("/ByteRange points outside the file".into());
    }
    let mut data = bytes[a..a + alen].to_vec();
    data.extend_from_slice(&bytes[b..b + blen]);
    let contents = sig.get(b"Contents").and_then(Object::as_str).map_err(|_| "no /Contents".to_string())?;
    let blob = &contents[..der_len(contents).unwrap_or(contents.len()).min(contents.len())];
    let (name, trusted) = check_cms(blob, &data)?;
    let timestamped = blob.windows(DER_TIMESTAMP_TOKEN.len()).any(|w| w == DER_TIMESTAMP_TOKEN);
    Ok((name, b + blen == bytes.len(), trusted, timestamped))
}

/// Verifies a detached CMS signature over `data`; returns (signer name, chain trusted).
#[cfg(windows)]
fn check_cms(blob: &[u8], data: &[u8]) -> SResult<(String, bool)> {
    use windows::Win32::Security::Cryptography::{
        CertFreeCertificateChain, CertFreeCertificateContext, CertGetCertificateChain, CryptVerifyDetachedMessageSignature,
        CERT_CHAIN_CONTEXT, CERT_CHAIN_PARA, CERT_CONTEXT, CRYPT_VERIFY_MESSAGE_PARA, PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
    };
    let enc = X509_ASN_ENCODING.0 | PKCS_7_ASN_ENCODING.0;
    let para = CRYPT_VERIFY_MESSAGE_PARA {
        cbSize: std::mem::size_of::<CRYPT_VERIFY_MESSAGE_PARA>() as u32,
        dwMsgAndCertEncodingType: enc,
        ..Default::default()
    };
    let ptrs = [data.as_ptr()];
    let lens = [data.len() as u32];
    let mut signer: *mut CERT_CONTEXT = std::ptr::null_mut();
    unsafe {
        CryptVerifyDetachedMessageSignature(&para, 0, blob, 1, ptrs.as_ptr(), lens.as_ptr(), Some(&mut signer))
            .map_err(|err| format!("signature does not match the document: {}", err.message()))?;
        let name = cert_name(signer);
        let der = std::slice::from_raw_parts((*signer).pbCertEncoded, (*signer).cbCertEncoded as usize).to_vec();
        let chain_para = CERT_CHAIN_PARA { cbSize: std::mem::size_of::<CERT_CHAIN_PARA>() as u32, ..Default::default() };
        let mut chain: *mut CERT_CHAIN_CONTEXT = std::ptr::null_mut();
        let trusted = CertGetCertificateChain(None, signer, None, None, &chain_para, 0, None, &mut chain).is_ok()
            && !chain.is_null()
            && (*chain).TrustStatus.dwErrorStatus == 0;
        if !chain.is_null() {
            CertFreeCertificateChain(chain);
        }
        let _ = CertFreeCertificateContext(Some(signer));
        Ok((name, trusted || is_trusted_contact(&der)))
    }
}

/// Verifies a detached CMS signature over `data` with Security.framework.
#[cfg(target_os = "macos")]
fn check_cms(blob: &[u8], data: &[u8]) -> SResult<(String, bool)> {
    use security_framework::cms::CMSDecoder;
    use security_framework_sys::cms::CMSSignerStatus;
    use security_framework::policy::SecPolicy;
    let dec = CMSDecoder::create().map_err(e)?;
    dec.update_message(blob).map_err(e)?;
    dec.set_detached_content(data).map_err(e)?;
    dec.finalize_message().map_err(e)?;
    let status = dec.get_signer_status(0, &[SecPolicy::create_x509()]).map_err(e)?;
    match status.signer_status {
        CMSSignerStatus::kCMSSignerValid | CMSSignerStatus::kCMSSignerNeedsDetachedContent => {}
        CMSSignerStatus::kCMSSignerInvalidCert => {}
        other => return Err(format!("signature does not match the document ({other:?})")),
    }
    #[allow(deprecated)] // chain() needs macOS 12
    let contact = status.sec_trust.certificate_at_index(0).is_some_and(|c| is_trusted_contact(&c.to_der()));
    let trusted = contact || (status.signer_status == CMSSignerStatus::kCMSSignerValid && status.cert_verify_result.is_ok());
    #[allow(deprecated)] // chain() needs macOS 12; this works on every version
    let name = status
        .sec_trust
        .certificate_at_index(0)
        .map(|c| c.subject_summary())
        .unwrap_or_default();
    Ok((name, trusted))
}

/// Total length of the DER element at the start of `d` (the signature is
/// zero-padded to the reserved size).
fn der_len(d: &[u8]) -> Option<usize> {
    let first = *d.get(1)?;
    if first < 0x80 {
        return Some(2 + first as usize);
    }
    let n = (first & 0x7F) as usize;
    let len = d.get(2..2 + n)?.iter().fold(0usize, |acc, &b| acc << 8 | b as usize);
    Some(2 + n + len)
}

// --------------------------------------------------------- macOS keychain

/// A signing identity (certificate + private key) from the macOS keychain.
#[cfg(target_os = "macos")]
pub struct Certificate {
    identity: security_framework::identity::SecIdentity,
    pub subject: String,
}

#[cfg(target_os = "macos")]
impl Certificate {
    /// Every identity in the user's keychains that has a usable certificate.
    pub fn all() -> SResult<Vec<Self>> {
        use security_framework::item::{ItemClass, ItemSearchOptions, Limit, Reference, SearchResult};
        let found = match ItemSearchOptions::new().class(ItemClass::identity()).load_refs(true).limit(Limit::All).search() {
            Ok(r) => r,
            // errSecItemNotFound: no identities at all.
            Err(err) if err.code() == -25300 => Vec::new(),
            Err(err) => return Err(e(err)),
        };
        let mut out: Vec<Self> = found
            .into_iter()
            .filter_map(|r| match r {
                SearchResult::Ref(Reference::Identity(identity)) => {
                    let subject = identity.certificate().ok()?.subject_summary();
                    Some(Self { identity, subject })
                }
                _ => None,
            })
            .collect();
        out.sort_by(|a, b| a.subject.cmp(&b.subject));
        out.dedup_by(|a, b| a.subject == b.subject);
        Ok(out)
    }

    pub fn by_subject(subject: &str) -> SResult<Option<Self>> {
        Ok(Self::all()?.into_iter().find(|c| c.subject == subject))
    }

    /// Detached CMS signature with SHA-256 and the certificate chain; with
    /// `tsa`, an RFC 3161 timestamp is added (see `tsa.rs`).
    pub fn sign(&self, data: &[u8], tsa: Option<&str>) -> SResult<Vec<u8>> {
        use security_framework::cms::{CMSEncoder, SignedAttributes, CMS_DIGEST_ALGORITHM_SHA256};
        use security_framework_sys::cms::CMSCertificateChainMode;
        let enc = CMSEncoder::create().map_err(e)?;
        enc.set_signer_algorithm(CMS_DIGEST_ALGORITHM_SHA256).map_err(e)?;
        enc.add_signers(&[self.identity.clone()]).map_err(e)?;
        enc.set_has_detached_content(true).map_err(e)?;
        enc.add_signed_attributes(SignedAttributes::SIGNING_TIME).map_err(e)?;
        enc.set_certificate_chain_mode(CMSCertificateChainMode::kCMSCertificateChain).map_err(e)?;
        enc.update_content(data).map_err(e)?;
        let blob = enc.get_encoded_content().map_err(e)?;
        match tsa {
            Some(url) if !url.trim().is_empty() => crate::tsa::timestamp(&blob, url.trim()),
            _ => Ok(blob),
        }
    }
}

/// Creates a self-signed signing identity with openssl and imports it into
/// the login keychain (macOS may ask for the keychain password).
#[cfg(target_os = "macos")]
pub fn create_self_signed_id(name: &str, email: &str) -> SResult<()> {
    use std::process::Command;
    let clean = |s: &str| s.chars().filter(|c| !"/=,+<>#;\"\\".contains(*c)).collect::<String>();
    let dir = std::env::temp_dir().join(format!("speedf_id_{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(e)?;
    let run = |cmd: &mut Command| -> SResult<()> {
        let out = cmd.output().map_err(e)?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    };
    let cnf = dir.join("id.cnf");
    let mut dn = format!("CN = {}", clean(name));
    if !email.is_empty() {
        dn += &format!("\nemailAddress = {}", clean(email));
    }
    std::fs::write(
        &cnf,
        format!(
            "[req]\nprompt = no\ndistinguished_name = dn\nx509_extensions = ext\n[dn]\n{dn}\n[ext]\n\
             keyUsage = critical, digitalSignature, nonRepudiation\n\
             extendedKeyUsage = emailProtection, 1.2.840.113583.1.1.5\n"
        ),
    )
    .map_err(e)?;
    let (key, crt, p12) = (dir.join("id.key"), dir.join("id.crt"), dir.join("id.p12"));
    let pass = format!("speedf{}", std::process::id());
    let result = (|| {
        run(Command::new("/usr/bin/openssl")
            .args(["req", "-x509", "-newkey", "rsa:2048", "-sha256", "-days", "1825", "-nodes", "-config"])
            .arg(&cnf)
            .arg("-keyout")
            .arg(&key)
            .arg("-out")
            .arg(&crt))?;
        run(Command::new("/usr/bin/openssl")
            .args(["pkcs12", "-export", "-inkey"])
            .arg(&key)
            .arg("-in")
            .arg(&crt)
            .arg("-out")
            .arg(&p12)
            .arg("-passout")
            .arg(format!("pass:{pass}")))?;
        run(Command::new("/usr/bin/security").arg("import").arg(&p12).args(["-P", &pass, "-T", "/usr/bin/codesign"]))
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result.map_err(|m| format!("Creating the digital ID failed: {m}"))
}

#[cfg(windows)]
unsafe fn cert_name(ctx: *const windows::Win32::Security::Cryptography::CERT_CONTEXT) -> String {
    use windows::Win32::Security::Cryptography::{CertGetNameStringW, CERT_NAME_SIMPLE_DISPLAY_TYPE};
    let mut buf = [0u16; 256];
    let n = CertGetNameStringW(ctx, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut buf));
    String::from_utf16_lossy(&buf[..(n as usize).saturating_sub(1)])
}

/// Creates a self-signed signing certificate in the user's personal store.
#[cfg(windows)]
pub fn create_self_signed_id(name: &str, email: &str) -> SResult<()> {
    const SCRIPT: &str = r#"
param([string]$Name, [string]$Email)
$ErrorActionPreference = 'Stop'
$subject = "CN=$($Name -replace '[,=+<>#;"]', ' ')"
if ($Email) { $subject += ", E=$($Email -replace '[,=+<>#;"]', '')" }
New-SelfSignedCertificate -Subject $subject -CertStoreLocation Cert:\CurrentUser\My `
  -KeyUsage DigitalSignature, NonRepudiation -KeyAlgorithm RSA -KeyLength 2048 -HashAlgorithm SHA256 `
  -KeyExportPolicy Exportable -NotAfter (Get-Date).AddYears(5) -Type Custom `
  -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.4,1.2.840.113583.1.1.5') | Out-Null
"#;
    use std::os::windows::process::CommandExt;
    let script = std::env::temp_dir().join("speedf_new_id.ps1");
    std::fs::write(&script, SCRIPT).map_err(e)?;
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .args(["-Name", name, "-Email", email])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(e)?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("Creating the digital ID failed: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

// ------------------------------------------------------- trusted contacts

/// Protect › Trusted Contacts: certificates whose signatures count as
/// trusted even when they do not chain to a system root (e.g. a colleague's
/// self-signed digital ID). Stored as SHA-256 fingerprints in Speedf's
/// settings folder.
fn contacts_file() -> Option<std::path::PathBuf> {
    crate::platform::config_dir().map(|d| d.join("trusted_contacts.txt"))
}

fn fingerprint(der: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(der).iter().map(|b| format!("{b:02X}")).collect()
}

/// (fingerprint, name) of every trusted contact.
pub fn trusted_contacts() -> Vec<(String, String)> {
    let Some(text) = contacts_file().and_then(|p| std::fs::read_to_string(p).ok()) else { return Vec::new() };
    text.lines().filter_map(|l| l.split_once('\t')).map(|(f, n)| (f.to_string(), n.to_string())).collect()
}

fn is_trusted_contact(der: &[u8]) -> bool {
    let fp = fingerprint(der);
    trusted_contacts().iter().any(|(f, _)| *f == fp)
}

fn write_contacts(list: &[(String, String)]) -> SResult<()> {
    let path = contacts_file().ok_or("No settings folder")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(e)?;
    }
    let text: String = list.iter().map(|(f, n)| format!("{f}\t{n}\n")).collect();
    std::fs::write(path, text).map_err(e)
}

/// DER bytes from a .cer/.crt/.pem file (binary DER or Base64 PEM).
pub fn read_certificate(data: &[u8]) -> SResult<Vec<u8>> {
    if data.first() == Some(&0x30) {
        return Ok(data.to_vec());
    }
    let text = String::from_utf8_lossy(data);
    let b64: String = text.lines().filter(|l| !l.starts_with("-----")).collect::<String>().split_whitespace().collect();
    let decoded = base64_decode(&b64).ok_or("The file is not a certificate (expected DER or PEM)")?;
    if decoded.first() != Some(&0x30) {
        return Err("The file is not a certificate (expected DER or PEM)".into());
    }
    Ok(decoded)
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    };
    let bytes: Vec<u8> = s.bytes().filter(|&c| c != b'=').collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            n |= val(c)? << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

/// A readable name for a certificate (its subject).
pub fn certificate_name(der: &[u8]) -> String {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Security::Cryptography::{CertCreateCertificateContext, CertFreeCertificateContext, PKCS_7_ASN_ENCODING, X509_ASN_ENCODING};
        let ctx = CertCreateCertificateContext(X509_ASN_ENCODING | PKCS_7_ASN_ENCODING, der);
        if !ctx.is_null() {
            let name = cert_name(ctx);
            let _ = CertFreeCertificateContext(Some(ctx));
            if !name.is_empty() {
                return name;
            }
        }
    }
    #[cfg(target_os = "macos")]
    if let Ok(c) = security_framework::certificate::SecCertificate::from_der(der) {
        return c.subject_summary();
    }
    format!("Certificate {}", &fingerprint(der)[..16])
}

pub fn add_trusted_contact(der: &[u8]) -> SResult<String> {
    let fp = fingerprint(der);
    let name = certificate_name(der);
    let mut list = trusted_contacts();
    if !list.iter().any(|(f, _)| *f == fp) {
        list.push((fp, name.clone()));
        write_contacts(&list)?;
    }
    Ok(name)
}

pub fn remove_trusted_contact(fp: &str) -> SResult<()> {
    let list: Vec<(String, String)> = trusted_contacts().into_iter().filter(|(f, _)| f != fp).collect();
    write_contacts(&list)
}
// ------------------------------------------------- certificate security

/// Protect › Certificate Security: the document opens only for holders of
/// one of the recipients' private keys (Adobe.PubSec, adbe.pkcs7.s5, AES-256),
/// the same scheme Acrobat and Nitro use.
pub fn encrypt_for_certificates(bytes: &[u8], recipients: &[Vec<u8>], p: &Protection) -> SResult<Vec<u8>> {
    use sha2::{Digest, Sha256};
    if recipients.is_empty() {
        return Err("Add at least one recipient certificate".into());
    }
    let mut doc = load(bytes)?;
    ensure_id(&mut doc, bytes);
    let perms = p.permissions();
    // 20-byte seed + permissions (big-endian, with the reserved high bits set).
    let seed: Vec<u8> = random_key()[..20].to_vec();
    let mut data = seed.clone();
    data.extend_from_slice(&(perms.bits() as u32 | 0xFFFF_F0C0).to_be_bytes());
    let envelope = cms_envelope(&data, recipients)?;
    let mut h = Sha256::new();
    h.update(&seed);
    h.update(&envelope);
    if !p.encrypt_metadata {
        h.update([0xFF; 4]);
    }
    let key: [u8; 32] = h.finalize().into();

    let filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let owner = random_password_bytes();
    let version = EncryptionVersion::V5 {
        encrypt_metadata: p.encrypt_metadata,
        crypt_filters: BTreeMap::from([(b"DefaultCryptFilter".to_vec(), filter)]),
        file_encryption_key: &key,
        stream_filter: b"DefaultCryptFilter".to_vec(),
        string_filter: b"DefaultCryptFilter".to_vec(),
        owner_password: &owner,
        user_password: &owner,
        permissions: perms,
    };
    let state = EncryptionState::try_from(version).map_err(e)?;
    doc.encrypt(&state).map_err(e)?;
    // Replace the standard handler dictionary with the public-key one.
    let mut cf = Dictionary::new();
    cf.set("Type", Object::Name(b"CryptFilter".to_vec()));
    cf.set("CFM", Object::Name(b"AESV3".to_vec()));
    cf.set("Length", Object::Integer(32));
    cf.set("AuthEvent", Object::Name(b"DocOpen".to_vec()));
    cf.set("EncryptMetadata", Object::Boolean(p.encrypt_metadata));
    cf.set("Recipients", Object::Array(vec![Object::String(envelope, StringFormat::Hexadecimal)]));
    let mut filters = Dictionary::new();
    filters.set("DefaultCryptFilter", Object::Dictionary(cf));
    let mut enc = Dictionary::new();
    enc.set("Filter", Object::Name(b"Adobe.PubSec".to_vec()));
    enc.set("SubFilter", Object::Name(b"adbe.pkcs7.s5".to_vec()));
    enc.set("V", Object::Integer(5));
    enc.set("Length", Object::Integer(256));
    enc.set("CF", Object::Dictionary(filters));
    enc.set("StmF", Object::Name(b"DefaultCryptFilter".to_vec()));
    enc.set("StrF", Object::Name(b"DefaultCryptFilter".to_vec()));
    enc.set("EncryptMetadata", Object::Boolean(p.encrypt_metadata));
    let id = doc.trailer.get(b"Encrypt").and_then(Object::as_reference).map_err(e)?;
    doc.objects.insert(id, Object::Dictionary(enc));
    save(&mut doc)
}

fn random_password_bytes() -> String {
    random_key().iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether the file uses certificate (public-key) security.
pub fn is_certificate_encrypted(bytes: &[u8]) -> bool {
    let Ok(doc) = Document::load_mem(&mask_encrypt_key(bytes)) else { return false };
    let enc = match doc.trailer.get(b"EncrypX") {
        Ok(Object::Reference(r)) => doc.get_dictionary(*r).ok().cloned(),
        Ok(Object::Dictionary(d)) => Some(d.clone()),
        _ => None,
    };
    enc.is_some_and(|d| d.get(b"Filter").and_then(Object::as_name).is_ok_and(|f| f == b"Adobe.PubSec"))
}

/// Opens a certificate-secured file with a private key from the user's
/// certificate store/keychain; returns the decrypted, unencrypted bytes.
pub fn decrypt_with_certificate(bytes: &[u8]) -> SResult<Vec<u8>> {
    use lopdf::encryption::decrypt_object;
    use sha2::{Digest, Sha256};
    // lopdf only loads the objects of encrypted files it can authenticate, so
    // hide the /Encrypt entry (same length keeps the xref offsets valid) and
    // decrypt the objects here.
    let masked = mask_encrypt_key(bytes);
    let mut doc = Document::load_mem(&masked).map_err(|err| format!("Cannot parse PDF: {err}"))?;
    let enc_id = doc.trailer.get(b"EncrypX").and_then(Object::as_reference).map_err(|_| "The file is not certificate-encrypted".to_string())?;
    let enc = doc.get_dictionary(enc_id).map_err(e)?.clone();
    let v = enc.get(b"V").and_then(Object::as_i64).unwrap_or(0);
    if v != 5 {
        return Err("Only 256-bit AES certificate security is supported".into());
    }
    let cf = enc.get(b"CF").and_then(Object::as_dict).map_err(|_| "Missing crypt filters".to_string())?;
    let (cf_name, filter) = cf.iter().next().ok_or("Missing crypt filter")?;
    let filter = filter.as_dict().map_err(e)?;
    let encrypt_metadata = filter.get(b"EncryptMetadata").and_then(Object::as_bool).unwrap_or(true);
    let recipients: Vec<Vec<u8>> = filter
        .get(b"Recipients")
        .or_else(|_| enc.get(b"Recipients"))
        .and_then(Object::as_array)
        .map_err(|_| "No recipients in the file".to_string())?
        .iter()
        .filter_map(|o| o.as_str().ok().map(<[u8]>::to_vec))
        .collect();
    let mut seed = None;
    for r in &recipients {
        if let Ok(d) = cms_open(r) {
            if d.len() >= 20 {
                seed = Some(d[..20].to_vec());
                break;
            }
        }
    }
    let seed = seed.ok_or("None of your digital IDs can open this document")?;
    let mut h = Sha256::new();
    h.update(&seed);
    for r in &recipients {
        h.update(r);
    }
    if !encrypt_metadata {
        h.update([0xFF; 4]);
    }
    let key: [u8; 32] = h.finalize().into();
    let filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let pw = random_password_bytes();
    let state = EncryptionState::try_from(EncryptionVersion::V5 {
        encrypt_metadata,
        crypt_filters: BTreeMap::from([(cf_name.clone(), filter)]),
        file_encryption_key: &key,
        stream_filter: cf_name.clone(),
        string_filter: cf_name.clone(),
        owner_password: &pw,
        user_password: &pw,
        permissions: Permissions::all(),
    })
    .map_err(e)?;
    for (&id, obj) in doc.objects.iter_mut() {
        if id == enc_id {
            continue;
        }
        decrypt_object(&state, id, obj).map_err(|err| format!("Cannot decrypt object {}: {err:?}", id.0))?;
    }
    doc.trailer.remove(b"EncrypX");
    doc.objects.remove(&enc_id);
    save(&mut doc)
}

/// The file with every `/Encrypt` name turned into `/EncrypX`.
fn mask_encrypt_key(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let pat = b"/Encrypt";
    let mut i = 0;
    while i + pat.len() <= out.len() {
        if &out[i..i + pat.len()] == pat && !out.get(i + pat.len()).is_some_and(|c| c.is_ascii_alphanumeric()) {
            out[i + pat.len() - 1] = b'X';
            i += pat.len();
        } else {
            i += 1;
        }
    }
    out
}

/// PKCS#7 EnvelopedData of `data` for the recipient certificates (DER).
#[cfg(windows)]
fn cms_envelope(data: &[u8], recipients: &[Vec<u8>]) -> SResult<Vec<u8>> {
    use windows::core::PSTR;
    use windows::Win32::Security::Cryptography::{
        CertCreateCertificateContext, CertFreeCertificateContext, CryptEncryptMessage, CERT_CONTEXT, CRYPT_ALGORITHM_IDENTIFIER, CRYPT_ENCRYPT_MESSAGE_PARA,
        PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
    };
    let enc = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;
    let oid = b"2.16.840.1.101.3.4.1.42\0"; // AES-256-CBC
    unsafe {
        let certs: Vec<*const CERT_CONTEXT> = recipients.iter().map(|d| CertCreateCertificateContext(enc, d) as *const CERT_CONTEXT).collect();
        if certs.iter().any(|c| c.is_null()) {
            for c in certs.iter().filter(|c| !c.is_null()) {
                let _ = CertFreeCertificateContext(Some(*c));
            }
            return Err("A recipient certificate could not be read".into());
        }
        let para = CRYPT_ENCRYPT_MESSAGE_PARA {
            cbSize: std::mem::size_of::<CRYPT_ENCRYPT_MESSAGE_PARA>() as u32,
            dwMsgEncodingType: enc.0,
            ContentEncryptionAlgorithm: CRYPT_ALGORITHM_IDENTIFIER { pszObjId: PSTR(oid.as_ptr() as *mut u8), ..Default::default() },
            ..Default::default()
        };
        let mut len = 0u32;
        let r = CryptEncryptMessage(&para, &certs, Some(data), None, &mut len);
        let mut out = vec![0u8; len as usize];
        let r = r.and_then(|_| CryptEncryptMessage(&para, &certs, Some(data), Some(out.as_mut_ptr()), &mut len));
        for c in certs {
            let _ = CertFreeCertificateContext(Some(c));
        }
        r.map_err(|err| format!("Cannot encrypt for the recipients: {}", err.message()))?;
        out.truncate(len as usize);
        Ok(out)
    }
}

/// Opens a PKCS#7 envelope with a private key from the user's "My" store.
#[cfg(windows)]
fn cms_open(blob: &[u8]) -> SResult<Vec<u8>> {
    use windows::core::w;
    use windows::Win32::Security::Cryptography::{CertCloseStore, CertOpenSystemStoreW, CryptDecryptMessage, CRYPT_DECRYPT_MESSAGE_PARA, PKCS_7_ASN_ENCODING, X509_ASN_ENCODING};
    unsafe {
        let mut store = CertOpenSystemStoreW(None, w!("MY")).map_err(|err| err.message())?;
        let para = CRYPT_DECRYPT_MESSAGE_PARA {
            cbSize: std::mem::size_of::<CRYPT_DECRYPT_MESSAGE_PARA>() as u32,
            dwMsgAndCertEncodingType: (X509_ASN_ENCODING | PKCS_7_ASN_ENCODING).0,
            cCertStore: 1,
            rghCertStore: &mut store,
            ..Default::default()
        };
        let mut len = 0u32;
        let r = CryptDecryptMessage(&para, blob, None, Some(&mut len), None);
        let mut out = vec![0u8; len as usize];
        let r = r.and_then(|_| CryptDecryptMessage(&para, blob, Some(out.as_mut_ptr()), Some(&mut len), None));
        let _ = CertCloseStore(Some(store), 0);
        r.map_err(|err| err.message().to_string())?;
        out.truncate(len as usize);
        Ok(out)
    }
}

#[cfg(target_os = "macos")]
fn cms_envelope(data: &[u8], recipients: &[Vec<u8>]) -> SResult<Vec<u8>> {
    use security_framework::certificate::SecCertificate;
    use security_framework::cms::CMSEncoder;
    let certs: Vec<SecCertificate> = recipients.iter().map(|d| SecCertificate::from_der(d).map_err(e)).collect::<SResult<_>>()?;
    let enc = CMSEncoder::create().map_err(e)?;
    enc.add_recipients(&certs).map_err(e)?;
    enc.update_content(data).map_err(e)?;
    enc.get_encoded_content().map_err(e)
}

#[cfg(target_os = "macos")]
fn cms_open(blob: &[u8]) -> SResult<Vec<u8>> {
    use security_framework::cms::CMSDecoder;
    let dec = CMSDecoder::create().map_err(e)?;
    dec.update_message(blob).map_err(e)?;
    dec.finalize_message().map_err(e)?;
    dec.get_content().map_err(e)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn cms_envelope(_: &[u8], _: &[Vec<u8>]) -> SResult<Vec<u8>> {
    Err("Certificate security is not available on this system".into())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn cms_open(_: &[u8]) -> SResult<Vec<u8>> {
    Err("Certificate security is not available on this system".into())
}
