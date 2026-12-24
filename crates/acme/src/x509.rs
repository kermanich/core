//! The few things that we have to know about a certificate, read from its DER: until when it is good and
//! which key it belongs to. Whether callers trust it is their question, not ours.
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};

/// Tag, content, the whole element, and what follows.
type Element<'a> = (u8, &'a [u8], &'a [u8], &'a [u8]);
pub(crate) fn element(b: &[u8]) -> Option<Element<'_>> {
    let (tag, first) = (*b.first()?, *b.get(1)? as usize);
    let (start, len) = match first {
        0..=0x7f => (2, first),
        0x81..=0x83 => {
            let n = first & 0x7f;
            (2 + n, b.get(2..2 + n)?.iter().fold(0, |l, x| l << 8 | *x as usize))
        }
        _ => return None,
    };
    let end = start.checked_add(len)?;
    Some((tag, b.get(start..end)?, b.get(..end)?, b.get(end..)?))
}
/// Elements that follow each other.
pub(crate) fn elements(mut b: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    let mut out = vec![];
    while !b.is_empty() {
        let (tag, content, _, rest) = element(b)?;
        out.push((tag, content));
        b = rest;
    }
    Some(out)
}

#[derive(Debug, PartialEq)]
pub struct Leaf {
    /// Milliseconds since 1970.
    pub from: u64,
    pub until: u64,
    /// The public key as it stands in there. For ECDSA a point.
    pub key: Vec<u8>,
}
fn der(chain: &str) -> Option<Vec<u8>> {
    let body: String = chain
        .lines()
        .skip_while(|l| !l.contains("BEGIN CERTIFICATE"))
        .skip(1)
        .take_while(|l| !l.starts_with('-'))
        .collect();
    STANDARD.decode(body).ok()
}
/// Serial number, algorithm, issuer, validity, subject, key, and what comes after.
fn fields(der: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    let mut fields = elements(element(element(der)?.1)?.1)?;
    // Version is there in everything newer than X.509 v1.
    if fields.first()?.0 == 0xa0 {
        fields.remove(0);
    }
    Some(fields)
}
/// How an authority calls this certificate when it is asked about the renewal: the key that has signed it and its
/// serial number. RFC 9773, section 4.1.
pub(crate) fn id(chain: &str) -> Option<String> {
    let der = der(chain)?;
    let fields = fields(&der)?;
    let more = fields.iter().find(|f| f.0 == 0xa3)?.1;
    let more = elements(element(more)?.1)?;
    // OID 2.5.29.35. The value is the last part, because `critical` may stand before it.
    let signer = more
        .iter()
        .filter_map(|e| elements(e.1))
        .find(|e| e.first() == Some(&(0x06, &[0x55, 0x1d, 0x23])))?;
    let inside = elements(element(signer.last()?.1)?.1)?;
    let key = inside.iter().find(|e| e.0 == 0x80)?.1;
    Some(format!("{}.{}", URL_SAFE_NO_PAD.encode(key), URL_SAFE_NO_PAD.encode(fields.first()?.1)))
}
/// The first certificate of a chain in PEM.
pub fn leaf(chain: &str) -> Option<Leaf> {
    let der = der(chain)?;
    let fields = fields(&der)?;
    let times = elements(fields.get(3)?.1)?;
    let key = elements(fields.get(5)?.1)?.get(1)?.1;
    Some(Leaf { from: time(times.first()?)?, until: time(times.get(1)?)?, key: key.get(1..)?.to_vec() })
}
/// `UTCTime` with two digits for the year, or `GeneralizedTime` with four. RFC 5280, section 4.1.2.5.
fn time((tag, text): &(u8, &[u8])) -> Option<u64> {
    let t = std::str::from_utf8(text).ok()?.strip_suffix('Z')?;
    let t = match tag {
        0x17 => format!("{}{t}", if t.get(..2)?.parse::<u8>().ok()? < 50 { "20" } else { "19" }),
        0x18 => t.to_owned(),
        _ => return None,
    };
    let n = |r: std::ops::Range<usize>| t.get(r)?.parse::<i8>().ok();
    let year = t.get(..4)?.parse().ok()?;
    let at =
        jiff::civil::DateTime::new(year, n(4..6)?, n(6..8)?, n(8..10)?, n(10..12)?, n(12..14)?, 0).ok()?;
    at.to_zoned(jiff::tz::TimeZone::UTC).ok()?.timestamp().as_millisecond().try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The certificate and the result are those of RFC 9773, appendix A and section 4.1.
    #[test]
    fn the_name_of_a_certificate_for_its_renewal() {
        let pem = "-----BEGIN CERTIFICATE-----
MIIBQzCB66ADAgECAgUAh2VDITAKBggqhkjOPQQDAjAVMRMwEQYDVQQDEwpFeGFt
cGxlIENBMCIYDzAwMDEwMTAxMDAwMDAwWhgPMDAwMTAxMDEwMDAwMDBaMBYxFDAS
BgNVBAMTC2V4YW1wbGUuY29tMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEeBZu
7cbpAYNXZLbbh8rNIzuOoqOOtmxA1v7cRm//AwyMwWxyHz4zfwmBhcSrf47NUAFf
qzLQ2PPQxdTXREYEnKMjMCEwHwYDVR0jBBgwFoAUaYhba4dGQEHhs3uEe6CuLN4B
yNQwCgYIKoZIzj0EAwIDRwAwRAIge09+S5TZAlw5tgtiVvuERV6cT4mfutXIlwTb
+FYN/8oCIClDsqBklhB9KAelFiYt9+6FDj3z4KGVelYM5MdsO3pK
-----END CERTIFICATE-----
";
        assert_eq!(id(pem).as_deref(), Some("aYhba4dGQEHhs3uEe6CuLN4ByNQ.AIdlQyE"));
    }
    #[test]
    fn reads_what_rcgen_writes() {
        let key = rcgen::KeyPair::generate().unwrap();
        for (year, n) in [(2026, 1_798_761_600_000), (2056, 2_745_532_800_000)] {
            let mut p = rcgen::CertificateParams::new(vec!["a.example".into()]).unwrap();
            p.not_before = rcgen::date_time_ymd(2026, 1, 1);
            p.not_after = rcgen::date_time_ymd(year + 1, 1, 1);
            let l = leaf(&p.self_signed(&key).unwrap().pem()).unwrap();
            assert_eq!((l.from, l.until), (1_767_225_600_000, n));
            assert_eq!(l.key, rcgen::PublicKeyData::der_bytes(&key));
        }
        assert_eq!((leaf(""), id("")), (None, None));
        assert_eq!(leaf("-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n"), None);
    }
}
