//! Text intelligence that runs locally: Smart Redact's sensitive-data
//! patterns, an extractive Summarize, and the word diff behind Compare.

use regex::Regex;

/// A kind of sensitive data Smart Redact can find.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sensitive {
    Email,
    Phone,
    CreditCard,
    Date,
    Url,
    IpAddress,
    Iban,
    /// Indonesian national ID (NIK, 16 digits).
    Nik,
    /// Indonesian tax number (NPWP).
    Npwp,
    /// US Social Security number.
    Ssn,
    /// Bank and other account numbers (8+ digits, possibly grouped).
    AccountNumber,
}

impl Sensitive {
    pub const ALL: [Sensitive; 11] = [
        Sensitive::Email,
        Sensitive::Phone,
        Sensitive::CreditCard,
        Sensitive::Date,
        Sensitive::Url,
        Sensitive::IpAddress,
        Sensitive::Iban,
        Sensitive::Nik,
        Sensitive::Npwp,
        Sensitive::Ssn,
        Sensitive::AccountNumber,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Sensitive::Email => "Email addresses",
            Sensitive::Phone => "Phone numbers",
            Sensitive::CreditCard => "Credit card numbers",
            Sensitive::Date => "Dates",
            Sensitive::Url => "Web addresses",
            Sensitive::IpAddress => "IP addresses",
            Sensitive::Iban => "IBANs",
            Sensitive::Nik => "NIK (Indonesian ID numbers)",
            Sensitive::Npwp => "NPWP (Indonesian tax numbers)",
            Sensitive::Ssn => "US Social Security numbers",
            Sensitive::AccountNumber => "Account numbers",
        }
    }

    pub fn regex(self) -> Regex {
        let p = match self {
            Sensitive::Email => r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}",
            Sensitive::Phone => r"(?:\+\d{1,3}[\s.-]?)?(?:\(\d{2,4}\)[\s.-]?)?\d{2,4}[\s.-]\d{3,4}[\s.-]\d{3,4}\b",
            Sensitive::CreditCard => r"\b(?:\d[ -]?){12,18}\d\b",
            Sensitive::Date => {
                r"\b(?:\d{1,2}[/.-]\d{1,2}[/.-]\d{2,4}|\d{4}-\d{2}-\d{2}|\d{1,2}\s+(?:Jan(?:uary|uari)?|Feb(?:ruary|ruari)?|Mar(?:ch|et)?|Apr(?:il)?|May|Mei|Jun[ei]?|Jul[iy]?|Aug(?:ust)?|Agu(?:stus)?|Sep(?:tember)?|Oct(?:ober)?|Okt(?:ober)?|Nov(?:ember)?|Dec(?:ember)?|Des(?:ember)?)\.?\s+\d{4})\b"
            }
            Sensitive::Url => r"\b(?:https?://|www\.)[^\s<>()]+",
            Sensitive::IpAddress => r"\b(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)\b",
            Sensitive::Iban => r"\b[A-Z]{2}\d{2}(?:\s?[A-Z0-9]{4}){2,7}(?:\s?[A-Z0-9]{1,3})?\b",
            Sensitive::Nik => r"\b\d{16}\b",
            Sensitive::Npwp => r"\b\d{2}\.\d{3}\.\d{3}\.\d-\d{3}\.\d{3}\b",
            Sensitive::Ssn => r"\b\d{3}-\d{2}-\d{4}\b",
            Sensitive::AccountNumber => r"\b\d{3,6}(?:\s?[ .-]\s?\d{3,6}){1,4}\b|\b\d{8,15}\b",
        };
        Regex::new(p).expect("valid pattern")
    }

    /// Extra check on a match (e.g. the Luhn checksum for card numbers).
    pub fn accepts(self, m: &str) -> bool {
        match self {
            Sensitive::CreditCard => luhn(m),
            Sensitive::Phone => m.chars().filter(char::is_ascii_digit).count() >= 8,
            _ => true,
        }
    }
}

fn luhn(s: &str) -> bool {
    let digits: Vec<u32> = s.chars().filter_map(|c| c.to_digit(10)).collect();
    if !(13..=19).contains(&digits.len()) {
        return false;
    }
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &d)| if i % 2 == 1 { let x = d * 2; if x > 9 { x - 9 } else { x } } else { d })
        .sum();
    sum % 10 == 0
}

/// All matches of the chosen kinds in `text` as (kind, byte range); later
/// kinds never re-match text an earlier kind already claimed.
#[cfg(test)]
pub fn find(text: &str, kinds: &[Sensitive]) -> Vec<(Sensitive, std::ops::Range<usize>)> {
    // Most specific patterns first, so e.g. a card number is not taken for a phone number.
    const PRIORITY: [Sensitive; 11] = [
        Sensitive::Email,
        Sensitive::Url,
        Sensitive::CreditCard,
        Sensitive::Iban,
        Sensitive::Npwp,
        Sensitive::Nik,
        Sensitive::Ssn,
        Sensitive::IpAddress,
        Sensitive::Date,
        Sensitive::Phone,
        Sensitive::AccountNumber,
    ];
    let mut out: Vec<(Sensitive, std::ops::Range<usize>)> = Vec::new();
    for k in PRIORITY.into_iter().filter(|k| kinds.contains(k)) {
        for m in k.regex().find_iter(text) {
            if !k.accepts(m.as_str()) || out.iter().any(|(_, r)| r.start < m.end() && m.start() < r.end) {
                continue;
            }
            out.push((k, m.range()));
        }
    }
    out.sort_by_key(|(_, r)| r.start);
    out
}

// --------------------------------------------------------------- summary

const STOP: &[&str] = &[
    "the", "a", "an", "and", "or", "of", "to", "in", "on", "for", "is", "are", "was", "were", "be", "by", "with", "as", "at", "this", "that",
    "it", "its", "from", "any", "all", "each", "not", "will", "shall", "may", "must", "can", "has", "have", "had", "which", "who", "their",
    "dan", "atau", "yang", "di", "ke", "dari", "untuk", "pada", "dengan", "ini", "itu", "adalah", "dalam", "akan", "tidak", "oleh", "sebagai",
];

/// Review › Summarize: the most representative sentences (by word
/// frequency), in document order. Works offline; no text leaves the computer.
pub fn summarize(text: &str, max_sentences: usize) -> Vec<String> {
    let norm = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let sentence_re = Regex::new(r"[^.!?]+[.!?]+").expect("valid pattern");
    let sentences: Vec<&str> = sentence_re.find_iter(&norm).map(|m| m.as_str().trim()).filter(|s| s.split_whitespace().count() >= 4).collect();
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 2).map(str::to_lowercase).filter(|w| !STOP.contains(&w.as_str())).collect()
    };
    let mut freq: std::collections::HashMap<String, f32> = std::collections::HashMap::new();
    for s in &sentences {
        for w in words(s) {
            *freq.entry(w).or_default() += 1.0;
        }
    }
    let mut scored: Vec<(usize, f32)> = sentences
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let ws = words(s);
            let score = ws.iter().map(|w| freq[w]).sum::<f32>() / (ws.len() as f32 + 4.0);
            // Opening sentences usually state the subject.
            (i, score * if i == 0 { 1.3 } else { 1.0 })
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut pick: Vec<usize> = scored.into_iter().take(max_sentences).map(|(i, _)| i).collect();
    pick.sort_unstable();
    pick.into_iter().map(|i| sentences[i].to_string()).collect()
}

// ------------------------------------------------------------------ diff

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Same,
    /// Only in the new version.
    Added,
}

/// Word-level diff (longest common subsequence). Returns, for each word of
/// `new`, whether it is unchanged or added, and the runs of `old` words that
/// were removed with the index in `new` they were removed before.
pub fn diff(old: &[String], new: &[String]) -> (Vec<Edit>, Vec<(usize, Vec<String>)>) {
    let (n, m) = (old.len(), new.len());
    // Trim common prefix and suffix to keep the table small.
    let mut pre = 0;
    while pre < n && pre < m && old[pre] == new[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < n - pre && suf < m - pre && old[n - 1 - suf] == new[m - 1 - suf] {
        suf += 1;
    }
    let (a, b) = (&old[pre..n - suf], &new[pre..m - suf]);
    let (an, bn) = (a.len(), b.len());
    let mut new_marks = vec![Edit::Same; m];
    let mut removed: Vec<(usize, Vec<String>)> = Vec::new();
    if an * bn > 25_000_000 {
        // Too large to align: treat the middle as replaced.
        for e in &mut new_marks[pre..m - suf] {
            *e = Edit::Added;
        }
        if an > 0 {
            removed.push((pre, a.to_vec()));
        }
        return (new_marks, removed);
    }
    let mut t = vec![0u32; (an + 1) * (bn + 1)];
    let at = |i: usize, j: usize| i * (bn + 1) + j;
    for i in (0..an).rev() {
        for j in (0..bn).rev() {
            t[at(i, j)] = if a[i] == b[j] { t[at(i + 1, j + 1)] + 1 } else { t[at(i + 1, j)].max(t[at(i, j + 1)]) };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut pending: Vec<String> = Vec::new();
    while i < an || j < bn {
        if i < an && j < bn && a[i] == b[j] {
            if !pending.is_empty() {
                removed.push((pre + j, std::mem::take(&mut pending)));
            }
            i += 1;
            j += 1;
        } else if j < bn && (i == an || t[at(i, j + 1)] >= t[at(i + 1, j)]) {
            new_marks[pre + j] = Edit::Added;
            j += 1;
        } else {
            pending.push(a[i].clone());
            i += 1;
        }
    }
    if !pending.is_empty() {
        removed.push((pre + bn, pending));
    }
    (new_marks, removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_sensitive_data() {
        let text = "Mail budi@example.com, call +62 812-3456-7890 or 021 555 1234. Card 4111 1111 1111 1111 \
                    (not 4111 1111 1111 1112). Born 12/03/1990 and 5 Maret 2024. NIK 3174012345678901, \
                    NPWP 01.234.567.8-901.000, SSN 123-45-6789, IP 192.168.1.10, www.speedf.dev. Account 1234- 5678-9012 ends.";
        let hits = find(text, &Sensitive::ALL);
        let got: Vec<(Sensitive, &str)> = hits.iter().map(|(k, r)| (*k, &text[r.clone()])).collect();
        for want in [
            (Sensitive::Email, "budi@example.com"),
            (Sensitive::Phone, "+62 812-3456-7890"),
            (Sensitive::CreditCard, "4111 1111 1111 1111"),
            (Sensitive::Date, "12/03/1990"),
            (Sensitive::Date, "5 Maret 2024"),
            (Sensitive::Nik, "3174012345678901"),
            (Sensitive::Npwp, "01.234.567.8-901.000"),
            (Sensitive::Ssn, "123-45-6789"),
            (Sensitive::IpAddress, "192.168.1.10"),
            (Sensitive::Url, "www.speedf.dev."),
            (Sensitive::AccountNumber, "1234- 5678-9012"),
        ] {
            assert!(got.contains(&want), "missing {want:?} in {got:?}");
        }
        assert!(!got.iter().any(|(k, s)| *k == Sensitive::CreditCard && s.ends_with("1112")));
    }

    #[test]
    fn summary_keeps_order() {
        let text = "The provider delivers document processing services to the client. The client pays the fees within thirty days. \
                    Weather was nice that day for everyone. Fees for document processing services are listed in the table below.";
        let s = summarize(text, 2);
        assert_eq!(s.len(), 2);
        assert!(s[0].starts_with("The provider"));
        assert!(!s.iter().any(|x| x.contains("Weather")));
    }

    #[test]
    fn word_diff() {
        let w = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        let (marks, removed) = diff(&w("the client pays fees within thirty days"), &w("the client pays all fees within sixty days"));
        assert_eq!(marks, vec![Edit::Same, Edit::Same, Edit::Same, Edit::Added, Edit::Same, Edit::Same, Edit::Added, Edit::Same]);
        assert_eq!(removed, vec![(7, vec!["thirty".to_string()])]);
    }
}
