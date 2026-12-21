//! RFC 3161 timestamps for CMS signatures, done by hand: a TimeStampReq is
//! built in DER, posted to the server with `curl`, and the returned token is
//! added to the SignerInfo as the id-aa-timeStampToken unsigned attribute.
//! Used on macOS, whose Security framework has no public timestamping API.

use sha2::{Digest, Sha256};

type TResult<T> = Result<T, String>;

const OID_SIGNED_DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02];
const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const OID_TIMESTAMP_TOKEN: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x10, 0x02, 0x0E];

const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;
const INTEGER: u8 = 0x02;
const OCTET_STRING: u8 = 0x04;
const NULL: u8 = 0x05;
const OID: u8 = 0x06;
const BOOLEAN: u8 = 0x01;
const CTX0: u8 = 0xA0;
const CTX1: u8 = 0xA1;

/// One DER element: its tag, the whole encoding, and the content bytes.
#[derive(Clone, Copy, Debug)]
pub struct Tlv<'a> {
    pub tag: u8,
    pub raw: &'a [u8],
    pub content: &'a [u8],
}

pub fn read(d: &[u8]) -> TResult<Tlv<'_>> {
    let bad = || "malformed DER".to_string();
    let tag = *d.first().ok_or_else(bad)?;
    let first = *d.get(1).ok_or_else(bad)?;
    let (len, hdr) = if first < 0x80 {
        (first as usize, 2)
    } else {
        let n = (first & 0x7F) as usize;
        if n == 0 || n > 4 {
            return Err(bad());
        }
        let len = d.get(2..2 + n).ok_or_else(bad)?.iter().fold(0usize, |a, &b| a << 8 | b as usize);
        (len, 2 + n)
    };
    let raw = d.get(..hdr + len).ok_or_else(bad)?;
    Ok(Tlv { tag, raw, content: &raw[hdr..] })
}

pub fn children(content: &[u8]) -> TResult<Vec<Tlv<'_>>> {
    let mut out = Vec::new();
    let mut rest = content;
    while !rest.is_empty() {
        let t = read(rest)?;
        rest = &rest[t.raw.len()..];
        out.push(t);
    }
    Ok(out)
}

pub fn encode(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let n = content.len();
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let bytes: Vec<u8> = n.to_be_bytes().into_iter().skip_while(|&b| b == 0).collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(content);
    out
}

fn concat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// The signature value (encryptedDigest) of the first signer.
pub fn signature_value(cms: &[u8]) -> TResult<Vec<u8>> {
    let (_, signer) = first_signer(cms)?;
    let fields = children(signer.content)?;
    fields
        .iter()
        .rev()
        .find(|t| t.tag == OCTET_STRING)
        .map(|t| t.content.to_vec())
        .ok_or_else(|| "no signature value in SignerInfo".into())
}

/// SignedData content and the first SignerInfo inside a ContentInfo.
fn first_signer(cms: &[u8]) -> TResult<(Tlv<'_>, Tlv<'_>)> {
    let ci = read(cms)?;
    let parts = children(ci.content)?;
    if parts.first().map(|o| o.content) != Some(OID_SIGNED_DATA) {
        return Err("not a CMS SignedData".into());
    }
    let sd = read(parts.get(1).ok_or("empty ContentInfo")?.content)?;
    let sd_parts = children(sd.content)?;
    let infos = sd_parts.last().filter(|t| t.tag == SET).ok_or("no signerInfos")?;
    let signer = *children(infos.content)?.first().ok_or("no signer")?;
    Ok((sd, signer))
}

/// Adds `token` (a DER TimeStampToken) as an unsigned attribute of the first
/// signer and re-encodes the ContentInfo.
pub fn attach_token(cms: &[u8], token: &[u8]) -> TResult<Vec<u8>> {
    let (sd, signer) = first_signer(cms)?;
    let attr = encode(SEQUENCE, &concat(&[&encode(OID, OID_TIMESTAMP_TOKEN), &encode(SET, token)]));

    let mut fields: Vec<Vec<u8>> = children(signer.content)?.iter().map(|t| t.raw.to_vec()).collect();
    match children(signer.content)?.last() {
        Some(last) if last.tag == CTX1 => {
            let merged = encode(CTX1, &concat(&[last.content, &attr]));
            *fields.last_mut().unwrap() = merged;
        }
        _ => fields.push(encode(CTX1, &attr)),
    }
    let new_signer = encode(SEQUENCE, &fields.concat());

    let sd_parts = children(sd.content)?;
    let infos = sd_parts.last().unwrap();
    let mut others: Vec<Vec<u8>> = children(infos.content)?.iter().skip(1).map(|t| t.raw.to_vec()).collect();
    others.insert(0, new_signer);
    let new_infos = encode(SET, &others.concat());
    let mut sd_fields: Vec<Vec<u8>> = sd_parts.iter().map(|t| t.raw.to_vec()).collect();
    *sd_fields.last_mut().unwrap() = new_infos;
    let new_sd = encode(SEQUENCE, &sd_fields.concat());
    Ok(encode(SEQUENCE, &concat(&[&encode(OID, OID_SIGNED_DATA), &encode(CTX0, &new_sd)])))
}

/// DER TimeStampReq for SHA-256 of `data`, asking for the TSA certificate.
pub fn request(data: &[u8], nonce: u64) -> Vec<u8> {
    let hash = Sha256::digest(data);
    let alg = encode(SEQUENCE, &concat(&[&encode(OID, OID_SHA256), &encode(NULL, &[])]));
    let imprint = encode(SEQUENCE, &concat(&[&alg, &encode(OCTET_STRING, &hash)]));
    let mut n = nonce.to_be_bytes().to_vec();
    n[0] &= 0x7F; // keep it positive
    encode(
        SEQUENCE,
        &concat(&[&encode(INTEGER, &[1]), &imprint, &encode(INTEGER, &n), &encode(BOOLEAN, &[0xFF])]),
    )
}

/// Extracts the TimeStampToken from a TimeStampResp, checking the status.
pub fn token_from_response(resp: &[u8]) -> TResult<Vec<u8>> {
    let r = read(resp)?;
    let parts = children(r.content)?;
    let status = children(parts.first().ok_or("empty response")?.content)?;
    let code = status.first().map(|s| s.content.iter().fold(0u32, |a, &b| a << 8 | b as u32)).unwrap_or(99);
    if code > 1 {
        return Err(format!("timestamp server refused the request (status {code})"));
    }
    parts.get(1).map(|t| t.raw.to_vec()).ok_or_else(|| "no token in response".into())
}

/// Timestamps the first signer of `cms` with the RFC 3161 server at `url`.
pub fn timestamp(cms: &[u8], url: &str) -> TResult<Vec<u8>> {
    let sig = signature_value(cms)?;
    let nonce = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (std::time::SystemTime::now(), std::process::id(), &sig).hash(&mut h);
        h.finish()
    };
    let req = request(&sig, nonce);
    let dir = std::env::temp_dir();
    let stamp = format!("{}_{nonce:x}", std::process::id());
    let (req_path, resp_path) = (dir.join(format!("speedf_{stamp}.tsq")), dir.join(format!("speedf_{stamp}.tsr")));
    std::fs::write(&req_path, &req).map_err(|e| e.to_string())?;
    let out = std::process::Command::new("curl")
        .args(["-sS", "--fail", "--max-time", "30", "-H", "Content-Type: application/timestamp-query", "--data-binary"])
        .arg(format!("@{}", req_path.display()))
        .arg("-o")
        .arg(&resp_path)
        .arg(url)
        .output();
    let _ = std::fs::remove_file(&req_path);
    let out = out.map_err(|e| format!("cannot run curl: {e}"))?;
    let resp = std::fs::read(&resp_path);
    let _ = std::fs::remove_file(&resp_path);
    if !out.status.success() {
        return Err(format!("timestamp request to {url} failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let token = token_from_response(&resp.map_err(|e| e.to_string())?)?;
    attach_token(cms, &token)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal ContentInfo/SignedData/SignerInfo with a fake signature value.
    fn fake_cms(with_unsigned: bool) -> Vec<u8> {
        let mut signer = vec![
            encode(INTEGER, &[1]),
            encode(SEQUENCE, &[]),
            encode(SEQUENCE, &encode(OID, OID_SHA256)),
            encode(SEQUENCE, &[]),
            encode(OCTET_STRING, &[0xAB; 300]),
        ];
        if with_unsigned {
            signer.push(encode(CTX1, &encode(SEQUENCE, &encode(OID, &[0x2A, 0x03]))));
        }
        let sd = encode(
            SEQUENCE,
            &concat(&[&encode(INTEGER, &[1]), &encode(SET, &[]), &encode(SEQUENCE, &[]), &encode(SET, &encode(SEQUENCE, &signer.concat()))]),
        );
        encode(SEQUENCE, &concat(&[&encode(OID, OID_SIGNED_DATA), &encode(CTX0, &sd)]))
    }

    #[test]
    fn attach_and_reparse() {
        for with_unsigned in [false, true] {
            let cms = fake_cms(with_unsigned);
            assert_eq!(signature_value(&cms).unwrap(), vec![0xAB; 300]);
            let token = encode(SEQUENCE, &[0x55; 200]);
            let out = attach_token(&cms, &token).unwrap();
            assert_eq!(read(&out).unwrap().raw.len(), out.len(), "outer length fixed up");
            let (_, signer) = first_signer(&out).unwrap();
            let last = *children(signer.content).unwrap().last().unwrap();
            assert_eq!(last.tag, CTX1);
            let attrs = children(last.content).unwrap();
            assert_eq!(attrs.len(), if with_unsigned { 2 } else { 1 });
            assert!(out.windows(token.len()).any(|w| w == token.as_slice()));
            assert_eq!(signature_value(&out).unwrap(), vec![0xAB; 300], "signature untouched");
        }
    }

    #[test]
    fn request_shape() {
        let req = request(b"abc", u64::MAX);
        let parts = children(read(&req).unwrap().content).unwrap();
        assert_eq!(parts.len(), 4);
        let imprint = children(parts[1].content).unwrap();
        assert_eq!(imprint[1].content, Sha256::digest(b"abc").as_slice());
        assert!(parts[2].content[0] < 0x80, "nonce positive");
    }
}
