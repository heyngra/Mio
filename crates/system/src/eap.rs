use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const BLOB_LIMIT: u64 = 256 * 1024;
pub const CERT_DIR: &str = "mio-certs";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    #[default]
    Peap,
    Ttls,
    Tls,
}

impl Method {
    pub const ALL: [Method; 3] = [Method::Peap, Method::Ttls, Method::Tls];

    pub fn label(self) -> &'static str {
        match self {
            Method::Peap => "PEAP",
            Method::Ttls => "TTLS",
            Method::Tls => "TLS",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Inner {
    #[default]
    Mschapv2,
    Pap,
}

impl Inner {
    pub const ALL: [Inner; 2] = [Inner::Mschapv2, Inner::Pap];

    pub fn label(self) -> &'static str {
        match self {
            Inner::Mschapv2 => "MSCHAPv2",
            Inner::Pap => "PAP",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Ca,
    Cert,
    Key,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Blob {
    pub name: String,
    #[serde(default)]
    pub pem: String,
    #[serde(default)]
    pub pkcs12: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Enterprise {
    pub method: Method,
    #[serde(default)]
    pub inner: Inner,
    pub identity: String,
    #[serde(default)]
    pub anonymous: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub ca: Option<Blob>,
    #[serde(default)]
    pub cert: Option<Blob>,
    #[serde(default)]
    pub key: Option<Blob>,
    #[serde(default)]
    pub skip_server_check: bool,
}

impl Enterprise {
    pub fn checks_server(&self) -> bool {
        self.method == Method::Tls || self.ca.is_some()
    }

    pub fn server_unchecked_ok(&self) -> bool {
        self.checks_server()
            || (self.skip_server_check
                && !(self.method == Method::Ttls && self.inner == Inner::Pap))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    BadText,
    BadFile,
    MissingCert,
    MissingIdentity,
    NoServerCheck,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Problem::BadText => "A field has a character that can't be used",
            Problem::BadFile => "That file isn't a certificate or key Mio can use",
            Problem::MissingCert => "Pick a certificate and its key",
            Problem::MissingIdentity => "Type the identity",
            Problem::NoServerCheck => "Pick a CA certificate or Don't check the server",
        })
    }
}

fn base64_line(line: &str) -> bool {
    line.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

fn label_ok(label: &str) -> bool {
    !label.is_empty() && label.bytes().all(|b| b.is_ascii_uppercase() || b == b' ')
}

pub fn pem_blocks(text: &str) -> Vec<(String, String)> {
    let mut blocks = Vec::new();
    let mut current: Option<(String, Vec<&str>)> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(label) = line
            .strip_prefix("-----BEGIN ")
            .and_then(|l| l.strip_suffix("-----"))
        {
            current = label_ok(label).then(|| (label.to_string(), vec![line]));
            continue;
        }
        let Some((label, lines)) = current.as_mut() else {
            continue;
        };
        if let Some(end) = line
            .strip_prefix("-----END ")
            .and_then(|l| l.strip_suffix("-----"))
        {
            if end == label.as_str() {
                lines.push(line);
                let body = lines.join("\n");
                blocks.push((label.clone(), body));
            }
            current = None;
            continue;
        }
        let header = line.starts_with("Proc-Type: ") || line.starts_with("DEK-Info: ");
        if line.is_empty() || header || base64_line(line) {
            lines.push(line);
        } else {
            current = None;
        }
    }
    blocks
}

fn is_key(label: &str) -> bool {
    label.ends_with("PRIVATE KEY")
}

fn der_body(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.first() != Some(&0x30) {
        return None;
    }
    let first = *bytes.get(1)?;
    let (len, head) = if first < 0x80 {
        (usize::from(first), 2)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 {
            return None;
        }
        let len = bytes
            .get(2..2 + count)?
            .iter()
            .fold(0usize, |acc, b| acc << 8 | usize::from(*b));
        (len, 2 + count)
    };
    (head + len == bytes.len()).then(|| &bytes[head..])
}

fn wrap(label: &str, der: &[u8]) -> String {
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in encoded.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----"));
    out
}

pub fn blob_from(name: &str, bytes: &[u8], slot: Slot) -> Option<(Blob, Option<Blob>)> {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".p12") || lower.ends_with(".pfx") {
        use base64::Engine;
        let blob = Blob {
            name: name.to_string(),
            pem: String::new(),
            pkcs12: base64::engine::general_purpose::STANDARD.encode(bytes),
        };
        return (slot != Slot::Ca && !bytes.is_empty()).then_some((blob, None));
    }
    let text = String::from_utf8_lossy(bytes);
    let blocks = pem_blocks(&text);
    if blocks.is_empty() {
        let Some(body) = der_body(bytes) else {
            return None;
        };
        let label = match slot {
            Slot::Key if body.first() == Some(&0x30) => "ENCRYPTED PRIVATE KEY",
            Slot::Key => "PRIVATE KEY",
            _ => "CERTIFICATE",
        };
        let blob = Blob {
            name: name.to_string(),
            pem: wrap(label, bytes),
            pkcs12: String::new(),
        };
        return Some((blob, None));
    }
    let join = |keys: bool| -> String {
        blocks
            .iter()
            .filter(|(label, _)| is_key(label) == keys)
            .map(|(_, body)| body.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let (certs, keys) = (join(false), join(true));
    let make = |pem: String| Blob {
        name: name.to_string(),
        pem,
        pkcs12: String::new(),
    };
    match slot {
        Slot::Ca => (!certs.is_empty()).then(|| (make(certs), None)),
        Slot::Key => (!keys.is_empty()).then(|| (make(keys), None)),
        Slot::Cert if certs.is_empty() => None,
        Slot::Cert => Some((make(certs), (!keys.is_empty()).then(|| make(keys)))),
    }
}

pub fn read_blob(path: &Path, slot: Slot) -> Option<(Blob, Option<Blob>)> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(BLOB_LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty() || bytes.len() as u64 > BLOB_LIMIT {
        return None;
    }
    let name = path.file_name()?.to_string_lossy().into_owned();
    blob_from(&name, &bytes, slot)
}

pub fn ell_escaped(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ' ' => out.push_str("\\s"),
            _ => out.push(ch),
        }
    }
    out
}

fn clean(value: &str) -> Result<&str, Problem> {
    if value.chars().any(char::is_control) {
        Err(Problem::BadText)
    } else {
        Ok(value)
    }
}

fn pem_only(blob: &Blob) -> Result<String, Problem> {
    let blocks = pem_blocks(&blob.pem);
    if blocks.is_empty() {
        return Err(Problem::BadFile);
    }
    Ok(blocks
        .into_iter()
        .map(|(_, body)| body)
        .collect::<Vec<_>>()
        .join("\n"))
}

fn pkcs12(blob: &Blob) -> Result<Vec<u8>, Problem> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(blob.pkcs12.as_bytes())
        .ok()
        .filter(|b| !b.is_empty() && b.len() as u64 <= BLOB_LIMIT)
        .ok_or(Problem::BadFile)
}

pub struct Profile {
    pub text: String,
    pub container: Option<(PathBuf, Vec<u8>)>,
}

pub fn profile(e: &Enterprise, container: &Path) -> Result<Profile, Problem> {
    let identity = clean(e.identity.trim())?;
    let anonymous = clean(e.anonymous.trim())?;
    let password = clean(&e.password)?;
    let domain = clean(e.domain.trim())?;
    if identity.is_empty() {
        return Err(Problem::MissingIdentity);
    }
    if !e.server_unchecked_ok() {
        return Err(Problem::NoServerCheck);
    }
    let method = e.method.label();
    let mut text = String::from("[Security]\n");
    text.push_str(&format!("EAP-Method={method}\n"));
    let outer = ell_escaped(if anonymous.is_empty() || e.method == Method::Tls {
        identity
    } else {
        anonymous
    });
    let (identity, password, domain) = (
        ell_escaped(identity),
        ell_escaped(password),
        ell_escaped(domain),
    );
    text.push_str(&format!("EAP-Identity={outer}\n"));
    let mut sections = String::new();
    let mut embed = |name: &str, pem: String| {
        sections.push_str(&format!("\n[@pem@{name}]\n{pem}\n"));
        format!("embed:{name}")
    };
    if let Some(ca) = &e.ca {
        let value = embed("mio_ca", pem_only(ca)?);
        text.push_str(&format!("EAP-{method}-CACert={value}\n"));
    }
    if !domain.is_empty() {
        text.push_str(&format!("EAP-{method}-ServerDomainMask={domain}\n"));
    }
    let mut written = None;
    match e.method {
        Method::Peap | Method::Ttls => {
            let phase2 = match (e.method, e.inner) {
                (Method::Peap, _) => "MSCHAPV2",
                (_, Inner::Pap) => "Tunneled-PAP",
                (_, Inner::Mschapv2) => "Tunneled-MSCHAPv2",
            };
            text.push_str(&format!("EAP-{method}-Phase2-Method={phase2}\n"));
            text.push_str(&format!("EAP-{method}-Phase2-Identity={identity}\n"));
            text.push_str(&format!("EAP-{method}-Phase2-Password={password}\n"));
        }
        Method::Tls => {
            let cert = e.cert.as_ref().ok_or(Problem::MissingCert)?;
            let locked = if cert.pkcs12.is_empty() {
                let value = embed("mio_cert", pem_only(cert)?);
                text.push_str(&format!("EAP-TLS-ClientCert={value}\n"));
                let key = e.key.as_ref().ok_or(Problem::MissingCert)?;
                let value = embed("mio_key", pem_only(key)?);
                text.push_str(&format!("EAP-TLS-ClientKey={value}\n"));
                key.pem.contains("ENCRYPTED")
            } else {
                let path = container.display().to_string();
                if path.chars().any(char::is_control) {
                    return Err(Problem::BadFile);
                }
                text.push_str(&format!("EAP-TLS-ClientCert={path}\n"));
                text.push_str(&format!("EAP-TLS-ClientKey={path}\n"));
                written = Some((container.to_path_buf(), pkcs12(cert)?));
                true
            };
            if locked && !password.is_empty() {
                text.push_str(&format!("EAP-TLS-ClientKeyPassphrase={password}\n"));
            }
        }
    }
    text.push_str(&sections);
    Ok(Profile {
        text,
        container: written,
    })
}

pub fn ready(e: &Enterprise) -> bool {
    if e.identity.trim().is_empty() {
        return false;
    }
    match e.method {
        Method::Peap | Method::Ttls => !e.password.is_empty() && e.server_unchecked_ok(),
        Method::Tls => e
            .cert
            .as_ref()
            .is_some_and(|c| !c.pkcs12.is_empty() || e.key.is_some()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CA: &str =
        "-----BEGIN CERTIFICATE-----\nMIIBszCCAVmgAwIBAgIU\nAbCd+/==\n-----END CERTIFICATE-----\n";
    const KEY: &str =
        "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG\n-----END PRIVATE KEY-----\n";

    fn peap() -> Enterprise {
        Enterprise {
            method: Method::Peap,
            identity: "bob".into(),
            anonymous: "anonymous@mio.test".into(),
            password: "bobpass".into(),
            domain: "radius.mio.test".into(),
            ca: Some(blob_from("ca.pem", CA.as_bytes(), Slot::Ca).unwrap().0),
            ..Enterprise::default()
        }
    }

    #[test]
    fn peap_profiles_embed_the_ca_and_use_the_outer_identity() {
        let p = profile(&peap(), Path::new("/x.p12")).unwrap();
        assert_eq!(
            p.text,
            "[Security]\nEAP-Method=PEAP\nEAP-Identity=anonymous@mio.test\nEAP-PEAP-CACert=embed:mio_ca\nEAP-PEAP-ServerDomainMask=radius.mio.test\nEAP-PEAP-Phase2-Method=MSCHAPV2\nEAP-PEAP-Phase2-Identity=bob\nEAP-PEAP-Phase2-Password=bobpass\n\n[@pem@mio_ca]\n-----BEGIN CERTIFICATE-----\nMIIBszCCAVmgAwIBAgIU\nAbCd+/==\n-----END CERTIFICATE-----\n"
        );
        assert!(p.container.is_none());
    }

    #[test]
    fn ttls_picks_the_tunneled_inner_method() {
        let mut e = peap();
        e.method = Method::Ttls;
        e.inner = Inner::Pap;
        e.anonymous.clear();
        let text = profile(&e, Path::new("/x")).unwrap().text;
        assert!(text.contains("EAP-Identity=bob\n"), "{text}");
        assert!(text.contains("EAP-TTLS-Phase2-Method=Tunneled-PAP\n"));
    }

    #[test]
    fn a_password_method_needs_a_ca_or_an_explicit_skip_and_pap_always_a_ca() {
        let mut e = peap();
        e.ca = None;
        assert_eq!(
            profile(&e, Path::new("/x")).err(),
            Some(Problem::NoServerCheck)
        );
        assert!(!ready(&e));
        e.skip_server_check = true;
        assert!(
            !profile(&e, Path::new("/x"))
                .unwrap()
                .text
                .contains("CACert")
        );
        assert!(ready(&e));
        e.method = Method::Ttls;
        e.inner = Inner::Pap;
        assert_eq!(
            profile(&e, Path::new("/x")).err(),
            Some(Problem::NoServerCheck)
        );
        assert!(!ready(&e));
    }

    #[test]
    fn tls_embeds_the_client_pair_or_points_at_a_container() {
        let both = format!("{CA}{KEY}");
        let (cert, key) = blob_from("me.pem", both.as_bytes(), Slot::Cert).unwrap();
        let e = Enterprise {
            method: Method::Tls,
            identity: "alice@mio.test".into(),
            anonymous: "ignored".into(),
            cert: Some(cert),
            key,
            ..Enterprise::default()
        };
        assert!(ready(&e));
        let text = profile(&e, Path::new("/x")).unwrap().text;
        assert!(text.contains("EAP-Identity=alice@mio.test\n"));
        assert!(text.contains("EAP-TLS-ClientCert=embed:mio_cert\n"));
        assert!(text.contains("EAP-TLS-ClientKey=embed:mio_key\n"));
        assert!(text.contains("[@pem@mio_key]\n-----BEGIN PRIVATE KEY-----"));
        assert!(!text.contains("ClientKeyPassphrase"));
        let leftover = Enterprise {
            password: "p12pass".into(),
            ..e.clone()
        };
        let text = profile(&leftover, Path::new("/x")).unwrap().text;
        assert!(!text.contains("ClientKeyPassphrase"));
        let sealed = KEY.replace("PRIVATE KEY", "ENCRYPTED PRIVATE KEY");
        let locked = Enterprise {
            key: blob_from("me.key", sealed.as_bytes(), Slot::Key).map(|b| b.0),
            ..leftover
        };
        let text = profile(&locked, Path::new("/x")).unwrap().text;
        assert!(text.contains("EAP-TLS-ClientKeyPassphrase=p12pass\n"));

        let (p12, none) = blob_from("me.p12", b"\x30\x82\x01", Slot::Cert).unwrap();
        assert!(none.is_none());
        let e = Enterprise {
            method: Method::Tls,
            identity: "alice@mio.test".into(),
            password: "p12pass".into(),
            cert: Some(p12),
            ..Enterprise::default()
        };
        let p = profile(&e, Path::new("/var/lib/iwd/mio-certs/aa.p12")).unwrap();
        assert!(
            p.text
                .contains("EAP-TLS-ClientCert=/var/lib/iwd/mio-certs/aa.p12\n")
        );
        assert!(p.text.contains("EAP-TLS-ClientKeyPassphrase=p12pass\n"));
        assert_eq!(p.container.unwrap().1, b"\x30\x82\x01");
    }

    #[test]
    fn newlines_and_foreign_sections_cannot_reach_the_profile() {
        let mut e = peap();
        e.password = "x\n[Security]\nEAP-Method=MD5".into();
        assert_eq!(profile(&e, Path::new("/x")).err(), Some(Problem::BadText));
        let mut e = peap();
        e.ca = Some(Blob {
            name: "ca".into(),
            pem: "-----BEGIN CERTIFICATE-----\n[General]\n-----END CERTIFICATE-----".into(),
            pkcs12: String::new(),
        });
        assert_eq!(profile(&e, Path::new("/x")).err(), Some(Problem::BadFile));
        let mut e = peap();
        e.identity = " ".into();
        assert_eq!(
            profile(&e, Path::new("/x")).err(),
            Some(Problem::MissingIdentity)
        );
    }

    #[test]
    fn der_files_are_wrapped_by_their_slot() {
        let (ca, _) = blob_from("ca.der", &[0x30, 0x03, 1, 2, 3], Slot::Ca).unwrap();
        assert!(
            ca.pem
                .starts_with("-----BEGIN CERTIFICATE-----\nMAMBAgM=\n")
        );
        let (key, _) = blob_from("k.der", &[0x30, 0x03, 0x02, 0x01, 0x00], Slot::Key).unwrap();
        assert!(key.pem.starts_with("-----BEGIN PRIVATE KEY-----"));
        let (locked, _) = blob_from("k.der", &[0x30, 0x02, 0x30, 0x00], Slot::Key).unwrap();
        assert!(
            locked
                .pem
                .starts_with("-----BEGIN ENCRYPTED PRIVATE KEY-----")
        );
        assert!(blob_from("notes.txt", b"0 notes", Slot::Ca).is_none());
        assert!(blob_from("cut.der", &[0x30, 0x05, 1, 2], Slot::Ca).is_none());
        assert!(blob_from("notes.txt", b"hello", Slot::Ca).is_none());
        assert!(blob_from("ca.p12", b"\x30", Slot::Ca).is_none());
    }
}
