//! Checking HLAE's detached OpenPGP signatures (research §20.2-§20.3).
//!
//! Just enough of [RFC 9580](https://www.rfc-editor.org/rfc/rfc9580) to
//! verify a `.asc` like the one beside each HLAE release asset: ASCII armor
//! (§6.2), one Signature packet (§4.2, §5.2.3) of version 4, binary type,
//! made by an Ed25519Legacy key (§5.2.3.3.1) over SHA-256/384/512, from one
//! of the keys pinned in [`HLAE_KEYS`]. Anything else is refused: a file
//! that doesn't verify is never run.
//!
//! The hashes and the Ed25519 check are ring's.

use std::io::Read;

use anyhow::{Context as _, Result, bail, ensure};
use ring::{digest, signature};

/// A pinned signing key: its v4 Public-Key packet body.
#[derive(Clone, Copy, Debug)]
pub struct PinnedKey {
    /// What the key is, for messages.
    pub label: &'static str,
    /// The Public-Key packet body (version 4, EdDSALegacy over Ed25519).
    pub body: &'static [u8],
}

/// HLAE's release signing key (research §20.2): fingerprint
/// `7707F41879766E341A2499D360C1592755AE313F`, created 2024-04-28.
pub const HLAE_KEYS: &[PinnedKey] = &[PinnedKey {
    label: "HLAE release key 60C1592755AE313F",
    body: &[
        0x04, 0x66, 0x2e, 0xa0, 0xca, 0x16, 0x09, 0x2b, 0x06, 0x01, 0x04, 0x01, 0xda, 0x47, 0x0f,
        0x01, 0x01, 0x07, 0x40, 0xb2, 0x99, 0xd9, 0x45, 0x61, 0x4a, 0x73, 0xc0, 0x69, 0x23, 0x30,
        0xf0, 0x0e, 0x16, 0x96, 0xc7, 0xa2, 0xea, 0xfd, 0x44, 0x07, 0x94, 0x28, 0xeb, 0x21, 0x1e,
        0x4a, 0x15, 0xdc, 0xcf, 0xe7, 0x01,
    ],
}];

/// Public-key algorithm 22, EdDSALegacy (RFC 9580 §9.1).
const ALG_EDDSA_LEGACY: u8 = 22;
/// The Ed25519Legacy curve OID, 1.3.6.1.4.1.11591.15.1 (RFC 9580 §9.2).
const OID_ED25519: &[u8] = &[0x2b, 0x06, 0x01, 0x04, 0x01, 0xda, 0x47, 0x0f, 0x01];

/// A pinned key, parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub fingerprint: [u8; 20],
    pub created: u32,
    pub ed25519: [u8; 32],
}

impl Key {
    /// Parse a v4 EdDSALegacy (Ed25519) Public-Key packet body (§5.5.2,
    /// §5.5.5.5) and work out its fingerprint (§5.5.4.2).
    pub fn parse(body: &[u8]) -> Result<Key> {
        let mut r = Reader(body);
        ensure!(r.u8()? == 4, "not a version 4 key");
        let created = r.u32()?;
        ensure!(r.u8()? == ALG_EDDSA_LEGACY, "not an EdDSALegacy key");
        let oid_len = r.u8()? as usize;
        ensure!(r.take(oid_len)? == OID_ED25519, "not an Ed25519 key");
        let point = r.mpi()?;
        ensure!(
            point.len() == 33 && point[0] == 0x40,
            "Ed25519 point not in prefixed native form"
        );
        ensure!(r.0.is_empty(), "trailing bytes after the key");
        let mut ed25519 = [0; 32];
        ed25519.copy_from_slice(&point[1..]);
        let len = u16::try_from(body.len()).context("key too long")?;
        let mut ctx = digest::Context::new(&digest::SHA1_FOR_LEGACY_USE_ONLY);
        ctx.update(&[0x99]);
        ctx.update(&len.to_be_bytes());
        ctx.update(body);
        let mut fingerprint = [0; 20];
        fingerprint.copy_from_slice(ctx.finish().as_ref());
        Ok(Key {
            fingerprint,
            created,
            ed25519,
        })
    }

    /// The low 64 bits of the fingerprint.
    pub fn key_id(&self) -> [u8; 8] {
        let mut id = [0; 8];
        id.copy_from_slice(&self.fingerprint[12..]);
        id
    }
}

/// Upper-case hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

/// A version 4 detached signature, parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub sig_type: u8,
    pub pub_alg: u8,
    pub hash_alg: u8,
    /// The packet body from the version octet through the hashed
    /// subpackets: what goes into the hash before the trailer.
    pub hashed: Vec<u8>,
    pub issuer_fingerprint: Option<[u8; 20]>,
    pub issuer_key_id: Option<[u8; 8]>,
    pub created: Option<u32>,
    /// Seconds after `created`; 0 or absent means it never expires.
    pub expires_after: Option<u32>,
    pub left16: [u8; 2],
    /// Ed25519 `R ‖ S`, each left-padded back to 32 octets.
    pub ed25519: [u8; 64],
}

/// The hash a signature uses, if Sightline accepts it.
fn hash_algorithm(id: u8) -> Result<&'static digest::Algorithm> {
    // RFC 9580 §9.5. EdDSALegacy needs at least 256 bits (§5.2.3.3).
    Ok(match id {
        8 => &digest::SHA256,
        9 => &digest::SHA384,
        10 => &digest::SHA512,
        other => bail!("signature uses hash algorithm {other}, which Sightline doesn't accept"),
    })
}

impl Signature {
    /// Read an armored detached signature (`-----BEGIN PGP SIGNATURE-----`).
    pub fn from_armor(text: &str) -> Result<Signature> {
        Signature::parse_packet(&dearmor(text)?)
    }

    /// Read one Signature packet (header and body).
    pub fn parse_packet(bytes: &[u8]) -> Result<Signature> {
        let (tag, body, rest) = packet(bytes)?;
        ensure!(tag == 2, "expected a Signature packet, found tag {tag}");
        ensure!(rest.is_empty(), "more than one packet in the signature");
        Signature::parse_body(body)
    }

    /// A v4 Signature packet body (RFC 9580 §5.2.3).
    pub fn parse_body(body: &[u8]) -> Result<Signature> {
        let mut r = Reader(body);
        let version = r.u8()?;
        ensure!(version == 4, "signature version {version}, expected 4");
        let sig_type = r.u8()?;
        let pub_alg = r.u8()?;
        let hash_alg = r.u8()?;
        let hashed_len = r.u16()? as usize;
        let hashed_subs = r.take(hashed_len)?;
        let hashed = body[..6 + hashed_len].to_vec();
        let unhashed_len = r.u16()? as usize;
        let unhashed_subs = r.take(unhashed_len)?;
        let left = r.take(2)?;
        let left16 = [left[0], left[1]];
        ensure!(
            pub_alg == ALG_EDDSA_LEGACY,
            "signature algorithm {pub_alg}, expected EdDSALegacy (22)"
        );
        let mut ed25519 = [0; 64];
        for half in ed25519.as_chunks_mut::<32>().0 {
            let v = r.mpi()?;
            ensure!(v.len() <= 32, "Ed25519 value longer than 32 octets");
            half[32 - v.len()..].copy_from_slice(v);
        }
        ensure!(r.0.is_empty(), "trailing bytes after the signature");

        let mut sig = Signature {
            sig_type,
            pub_alg,
            hash_alg,
            hashed,
            issuer_fingerprint: None,
            issuer_key_id: None,
            created: None,
            expires_after: None,
            left16,
            ed25519,
        };
        sig.read_subpackets(hashed_subs, true)?;
        sig.read_subpackets(unhashed_subs, false)?;
        Ok(sig)
    }

    /// Subpackets (RFC 9580 §5.2.3.7). Only hashed ones are trusted for
    /// creation and expiry; issuer IDs may be either (they only pick the
    /// key, and the signature check decides).
    fn read_subpackets(&mut self, mut data: &[u8], hashed: bool) -> Result<()> {
        while !data.is_empty() {
            let mut r = Reader(data);
            let first = r.u8()? as usize;
            let len = match first {
                0..192 => first,
                192..255 => ((first - 192) << 8) + r.u8()? as usize + 192,
                _ => r.u32()? as usize,
            };
            ensure!(len >= 1, "empty subpacket");
            let sub = r.take(len)?;
            data = r.0;
            let critical = sub[0] & 0x80 != 0;
            let kind = sub[0] & 0x7f;
            let value = &sub[1..];
            match kind {
                // Signature Creation Time (§5.2.3.11).
                2 if hashed => self.created = Some(be_u32(value)?),
                // Signature Expiration Time (§5.2.3.18).
                3 if hashed => self.expires_after = Some(be_u32(value)?),
                // Issuer Key ID (§5.2.3.12).
                16 => {
                    ensure!(value.len() == 8, "bad issuer key ID");
                    let mut id = [0; 8];
                    id.copy_from_slice(value);
                    self.issuer_key_id.get_or_insert(id);
                }
                // Issuer Fingerprint (§5.2.3.35): key version, then the
                // fingerprint (20 octets for v4).
                33 => {
                    if value.len() == 21 && value[0] == 4 {
                        let mut fp = [0; 20];
                        fp.copy_from_slice(&value[1..]);
                        self.issuer_fingerprint.get_or_insert(fp);
                    }
                }
                _ if critical && hashed => {
                    bail!(
                        "signature has a critical subpacket of type {kind} Sightline doesn't know"
                    )
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The hash context, with nothing fed yet: feed the file, then call
    /// [`Signature::finish`].
    pub fn hasher(&self) -> Result<digest::Context> {
        Ok(digest::Context::new(hash_algorithm(self.hash_alg)?))
    }

    /// Feed the trailer (RFC 9580 §5.2.4) and finish the hash.
    pub fn finish(&self, mut ctx: digest::Context) -> Result<digest::Digest> {
        let len = u32::try_from(self.hashed.len()).context("hashed data too long")?;
        ctx.update(&self.hashed);
        ctx.update(&[0x04, 0xff]);
        ctx.update(&len.to_be_bytes());
        Ok(ctx.finish())
    }

    /// The pinned key that made this signature, by issuer fingerprint, else
    /// by key ID.
    pub fn issuer<'a>(&self, keys: &'a [Key]) -> Result<&'a Key> {
        let found = match (&self.issuer_fingerprint, &self.issuer_key_id) {
            (Some(fp), _) => keys.iter().find(|k| &k.fingerprint == fp),
            (None, Some(id)) => keys.iter().find(|k| &k.key_id() == id),
            (None, None) => bail!("the signature doesn't say which key made it"),
        };
        found.with_context(|| {
            let who = self
                .issuer_fingerprint
                .map(|f| hex(&f))
                .or_else(|| self.issuer_key_id.map(|i| hex(&i)))
                .unwrap_or_default();
            format!("signed by key {who}, which isn't one of Sightline's pinned HLAE keys")
        })
    }

    /// Check a finished `digest` of the signed data against this signature
    /// and the pinned `keys`. `now` is Unix seconds.
    pub fn check_digest(&self, digest: &[u8], keys: &[Key], now: u64) -> Result<()> {
        ensure!(
            self.sig_type == 0x00,
            "signature type {:#04x}, expected a binary document signature",
            self.sig_type
        );
        let key = self.issuer(keys)?;
        let created = self.created.context("the signature has no creation time")?;
        ensure!(
            created >= key.created,
            "the signature is older than the key"
        );
        if let Some(after) = self.expires_after.filter(|&a| a > 0) {
            ensure!(
                u64::from(created) + u64::from(after) > now,
                "the signature has expired"
            );
        }
        ensure!(
            digest.get(..2) == Some(&self.left16[..]),
            "the file doesn't match the signature (hash prefix differs)"
        );
        signature::UnparsedPublicKey::new(&signature::ED25519, &key.ed25519)
            .verify(digest, &self.ed25519)
            .map_err(|_| anyhow::anyhow!("the signature is not valid for this file"))
    }
}

/// Verify `data` (read to the end) against an armored detached signature,
/// using the pinned `keys`. Returns the fingerprint of the key that signed.
pub fn verify_reader(
    mut data: impl Read,
    armored: &str,
    keys: &[PinnedKey],
    now: u64,
) -> Result<String> {
    let keys = keys
        .iter()
        .map(|k| Key::parse(k.body).with_context(|| format!("pinned key {}", k.label)))
        .collect::<Result<Vec<_>>>()?;
    let sig = Signature::from_armor(armored).context("reading the signature")?;
    let mut ctx = sig.hasher()?;
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = data.read(&mut buf).context("reading the signed file")?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    let digest = sig.finish(ctx)?;
    sig.check_digest(digest.as_ref(), &keys, now)?;
    Ok(hex(&sig.issuer(&keys)?.fingerprint))
}

/// The bytes inside `-----BEGIN PGP SIGNATURE-----` armor (RFC 9580 §6.2).
/// Armor headers are skipped; the CRC-24 line is ignored, as §6.1 requires
/// (the signature check protects the data).
pub fn dearmor(text: &str) -> Result<Vec<u8>> {
    let mut lines = text.lines().map(str::trim_end);
    lines
        .by_ref()
        .find(|l| *l == "-----BEGIN PGP SIGNATURE-----")
        .context("no BEGIN PGP SIGNATURE line")?;
    // Headers until the first blank line.
    for l in lines.by_ref() {
        if l.trim().is_empty() {
            break;
        }
        ensure!(l.contains(": "), "bad armor header line");
    }
    let mut b64 = String::new();
    let mut ended = false;
    for l in lines {
        if l == "-----END PGP SIGNATURE-----" {
            ended = true;
            break;
        }
        if l.starts_with('=') {
            continue;
        }
        b64.push_str(l.trim());
    }
    ensure!(ended, "no END PGP SIGNATURE line");
    base64_decode(&b64)
}

/// Standard base64 (RFC 4648 §4), padding optional.
fn base64_decode(s: &str) -> Result<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    }
    let s = s.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    for chunk in s.chunks(4) {
        ensure!(chunk.len() > 1, "bad base64 length");
        let mut acc = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            acc |= val(c).context("bad base64 character")? << (18 - 6 * i);
        }
        let bytes = acc.to_be_bytes();
        out.extend_from_slice(&bytes[1..chunk.len()]);
    }
    Ok(out)
}

/// One packet: (tag, body, what follows). RFC 9580 §4.2.
fn packet(bytes: &[u8]) -> Result<(u8, &[u8], &[u8])> {
    let mut r = Reader(bytes);
    let head = r.u8()?;
    ensure!(head & 0x80 != 0, "not an OpenPGP packet");
    let (tag, len) = if head & 0x40 == 0 {
        // Legacy format (§4.2.2).
        let tag = (head >> 2) & 0x0f;
        let len = match head & 0x03 {
            0 => r.u8()? as usize,
            1 => r.u16()? as usize,
            2 => r.u32()? as usize,
            _ => bail!("packet of indeterminate length"),
        };
        (tag, len)
    } else {
        // OpenPGP format (§4.2.1).
        let tag = head & 0x3f;
        let first = r.u8()? as usize;
        let len = match first {
            0..192 => first,
            192..224 => ((first - 192) << 8) + r.u8()? as usize + 192,
            255 => r.u32()? as usize,
            _ => bail!("partial-length packets aren't supported"),
        };
        (tag, len)
    };
    let body = r.take(len)?;
    Ok((tag, body, r.0))
}

fn be_u32(v: &[u8]) -> Result<u32> {
    let b: [u8; 4] = v.try_into().context("expected 4 octets")?;
    Ok(u32::from_be_bytes(b))
}

/// A cursor over bytes; every read is bounds-checked.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        ensure!(n <= self.0.len(), "truncated");
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32> {
        be_u32(self.take(4)?)
    }
    /// An MPI (§3.2): a 2-octet bit count, then the big-endian value.
    fn mpi(&mut self) -> Result<&'a [u8]> {
        let bits = self.u16()? as usize;
        self.take(bits.div_ceil(8))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    /// HLAE_Setup.exe.asc of v2.193.2, as published beside the release.
    const HLAE_ASC: &str = "-----BEGIN PGP SIGNATURE-----\n\n\
        iHUEABYKAB0WIQR3B/QYeXZuNBokmdNgwVknVa4xPwUCawUA3AAKCRBgwVknVa4x\n\
        P9R+AP960wtV90T30leYrey04R5pgD3MylhMZGOt9ShqM45EJwD+JVYZWX7+c/6w\n\
        oPzi5eZvgiVBId1xrRcbDiWm+zSmGQQ=\n\
        =JtMW\n\
        -----END PGP SIGNATURE-----\n";

    /// SHA-512 of HLAE_Setup.exe v2.193.2 followed by the signature
    /// trailer, worked out from the real file (research §20.3). Lets the
    /// real signature be checked without keeping the 8 MB installer.
    const HLAE_DIGEST: &str = "d47e0ca3915652a4a0c10b98751f230181e08bcc6f0ee461fd7f131d86b601f2\
        e1e490362cb06ffa6853d62b30b443d348a0863e37247389f713fcd32c175c4e";

    const NOW: u64 = 1_796_000_000; // 2026-11-30, roughly.

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn hlae_keys() -> Vec<Key> {
        HLAE_KEYS
            .iter()
            .map(|k| Key::parse(k.body).unwrap())
            .collect()
    }

    #[test]
    fn pinned_key_has_the_published_fingerprint() {
        let k = &hlae_keys()[0];
        assert_eq!(
            hex(&k.fingerprint),
            "7707F41879766E341A2499D360C1592755AE313F"
        );
        assert_eq!(hex(&k.key_id()), "60C1592755AE313F");
        assert_eq!(k.created, 0x662e_a0ca);
        assert_eq!(k.ed25519[..4], [0xb2, 0x99, 0xd9, 0x45]);
    }

    #[test]
    fn reads_hlaes_signature() {
        let sig = Signature::from_armor(HLAE_ASC).unwrap();
        assert_eq!(sig.sig_type, 0);
        assert_eq!(sig.pub_alg, 22);
        assert_eq!(sig.hash_alg, 10);
        assert_eq!(sig.hashed.len(), 6 + 29);
        assert_eq!(
            sig.issuer_fingerprint.map(|f| hex(&f)).as_deref(),
            Some("7707F41879766E341A2499D360C1592755AE313F")
        );
        assert_eq!(
            sig.issuer_key_id.map(|i| hex(&i)).as_deref(),
            Some("60C1592755AE313F")
        );
        assert_eq!(sig.created, Some(0x6b05_00dc));
        assert_eq!(sig.left16, [0xd4, 0x7e]);
    }

    #[test]
    fn hlaes_real_signature_verifies() {
        let sig = Signature::from_armor(HLAE_ASC).unwrap();
        let keys = hlae_keys();
        let digest = unhex(HLAE_DIGEST);
        sig.check_digest(&digest, &keys, NOW).unwrap();
        // One bit off anywhere fails.
        let mut bad = digest.clone();
        bad[40] ^= 1;
        assert!(sig.check_digest(&bad, &keys, NOW).is_err());
        let mut forged = sig.clone();
        forged.ed25519[10] ^= 1;
        assert!(forged.check_digest(&digest, &keys, NOW).is_err());
        // An unknown key is refused, by name.
        let mut stranger = keys[0].clone();
        stranger.fingerprint[0] ^= 1;
        let err = sig.check_digest(&digest, &[stranger], NOW).unwrap_err();
        assert!(
            err.to_string().contains("isn't one of Sightline's pinned"),
            "{err}"
        );
    }

    /// Set `SIGHTLINE_HLAE_SETUP` to a downloaded HLAE_Setup.exe v2.193.2.
    #[test]
    #[ignore]
    fn real_installer_verifies() {
        let path = std::env::var("SIGHTLINE_HLAE_SETUP").expect("SIGHTLINE_HLAE_SETUP");
        let file = std::fs::File::open(path).unwrap();
        let fp = verify_reader(file, HLAE_ASC, HLAE_KEYS, NOW).unwrap();
        assert_eq!(fp, "7707F41879766E341A2499D360C1592755AE313F");
    }

    // ---- Made-up keys and data ----

    /// A v4 EdDSALegacy key body for `public`.
    fn key_body(public: &[u8], created: u32) -> Vec<u8> {
        let mut b = vec![4];
        b.extend_from_slice(&created.to_be_bytes());
        b.push(22);
        b.push(OID_ED25519.len() as u8);
        b.extend_from_slice(OID_ED25519);
        b.extend_from_slice(&263u16.to_be_bytes());
        b.push(0x40);
        b.extend_from_slice(public);
        b
    }

    fn mpi(v: &[u8]) -> Vec<u8> {
        let v = &v[v.iter().position(|&b| b != 0).unwrap_or(v.len())..];
        let bits = if v.is_empty() {
            0
        } else {
            (v.len() - 1) * 8 + (8 - v[0].leading_zeros() as usize)
        };
        let mut out = (bits as u16).to_be_bytes().to_vec();
        out.extend_from_slice(v);
        out
    }

    /// Sign `data` the way GnuPG does for HLAE, with extra hashed
    /// subpackets, and armor it with a legacy-format header.
    fn sign(pair: &Ed25519KeyPair, key: &Key, data: &[u8], extra: &[u8], sig_type: u8) -> String {
        let mut hashed_subs = vec![22, 33, 4];
        hashed_subs.extend_from_slice(&key.fingerprint);
        hashed_subs.extend_from_slice(&[5, 2]);
        hashed_subs.extend_from_slice(&(key.created + 10).to_be_bytes());
        hashed_subs.extend_from_slice(extra);
        let mut body = vec![4, sig_type, 22, 10];
        body.extend_from_slice(&(hashed_subs.len() as u16).to_be_bytes());
        body.extend_from_slice(&hashed_subs);
        let hashed_len = body.len() as u32;
        let mut ctx = digest::Context::new(&digest::SHA512);
        ctx.update(data);
        ctx.update(&body);
        ctx.update(&[4, 0xff]);
        ctx.update(&hashed_len.to_be_bytes());
        let d = ctx.finish();
        let sig = pair.sign(d.as_ref());
        let (r, s) = sig.as_ref().split_at(32);
        let mut unhashed = vec![9, 16];
        unhashed.extend_from_slice(&key.key_id());
        body.extend_from_slice(&(unhashed.len() as u16).to_be_bytes());
        body.extend_from_slice(&unhashed);
        body.extend_from_slice(&d.as_ref()[..2]);
        body.extend_from_slice(&mpi(r));
        body.extend_from_slice(&mpi(s));
        let mut packet = vec![0x88, body.len() as u8];
        packet.extend_from_slice(&body);
        let b64 = base64_encode(&packet);
        let lines: Vec<&str> = b64
            .as_bytes()
            .chunks(64)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect();
        format!(
            "-----BEGIN PGP SIGNATURE-----\r\nComment: made up\r\n\r\n{}\r\n=AAAA\r\n-----END PGP SIGNATURE-----\r\n",
            lines.join("\r\n")
        )
    }

    fn base64_encode(data: &[u8]) -> String {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for c in data.chunks(3) {
            let n = c.len();
            let v = (u32::from(c[0]) << 16)
                | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
                | u32::from(*c.get(2).unwrap_or(&0));
            for i in 0..4 {
                if i <= n {
                    out.push(A[(v >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    fn made_up() -> (Ed25519KeyPair, &'static [u8], Key) {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let body: &'static [u8] =
            Box::leak(key_body(pair.public_key().as_ref(), 1_700_000_000).into_boxed_slice());
        let key = Key::parse(body).unwrap();
        (pair, body, key)
    }

    #[test]
    fn made_up_signature_round_trips() {
        let (pair, body, key) = made_up();
        let pinned = [PinnedKey {
            label: "test",
            body,
        }];
        let data = b"not really an installer".repeat(5000);
        let asc = sign(&pair, &key, &data, &[], 0);
        let fp = verify_reader(&data[..], &asc, &pinned, NOW).unwrap();
        assert_eq!(fp, hex(&key.fingerprint));
        // Different data fails.
        let mut other = data.clone();
        other[123] ^= 0x20;
        assert!(verify_reader(&other[..], &asc, &pinned, NOW).is_err());
        // HLAE's pinned key doesn't accept it.
        let err = verify_reader(&data[..], &asc, HLAE_KEYS, NOW).unwrap_err();
        assert!(format!("{err:#}").contains("pinned"), "{err:#}");
    }

    #[test]
    fn refuses_what_it_doesnt_know() {
        let (pair, body, key) = made_up();
        let pinned = [PinnedKey {
            label: "test",
            body,
        }];
        let data = b"data";
        // Text signature type.
        let asc = sign(&pair, &key, data, &[], 1);
        assert!(verify_reader(&data[..], &asc, &pinned, NOW).is_err());
        // An unknown critical subpacket (type 100 | 0x80).
        let asc = sign(&pair, &key, data, &[2, 0x80 | 100, 0], 0);
        let err = verify_reader(&data[..], &asc, &pinned, NOW).unwrap_err();
        assert!(format!("{err:#}").contains("critical"), "{err:#}");
        // An unknown non-critical one is fine.
        let asc = sign(&pair, &key, data, &[2, 100, 0], 0);
        assert!(verify_reader(&data[..], &asc, &pinned, NOW).is_ok());
        // Expired: 5 seconds after creation.
        let asc = sign(&pair, &key, data, &[5, 3, 0, 0, 0, 5], 0);
        let err = verify_reader(&data[..], &asc, &pinned, NOW).unwrap_err();
        assert!(format!("{err:#}").contains("expired"), "{err:#}");
        // Not armor, truncated armor, garbage.
        assert!(verify_reader(&data[..], "hello", &pinned, NOW).is_err());
        let cut = &asc[..asc.len() / 2];
        assert!(verify_reader(&data[..], cut, &pinned, NOW).is_err());
        for n in 0..40 {
            let _ = Signature::parse_packet(&dearmor(HLAE_ASC).unwrap()[..n]);
        }
    }

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGVsbG8").unwrap(), b"hello");
        assert_eq!(base64_decode("").unwrap(), b"");
        assert!(base64_decode("a").is_err());
        assert!(base64_decode("a$bc").is_err());
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
    }

    #[test]
    fn packet_lengths() {
        // Legacy, 2-octet length.
        let mut p = vec![0x89, 0x00, 0x03, 1, 2, 3, 9];
        assert_eq!(packet(&p).unwrap(), (2, &[1u8, 2, 3][..], &[9u8][..]));
        // OpenPGP format, two-octet length 192.
        p = vec![0xc2, 192, 0];
        p.extend(std::iter::repeat_n(7, 192));
        let (tag, body, rest) = packet(&p).unwrap();
        assert_eq!((tag, body.len(), rest.len()), (2, 192, 0));
        // Indeterminate and partial lengths are refused.
        assert!(packet(&[0x8b, 1]).is_err());
        assert!(packet(&[0xc2, 0xe0, 1]).is_err());
        assert!(packet(&[0x89, 0x00]).is_err());
    }
}
