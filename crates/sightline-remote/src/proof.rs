//! How both ends of the channel show they know the token without sending it
//! (research §28.5 T2).
//!
//! The client's hello carries a random nonce and
//! `HMAC-SHA256(token, "sightline client <nonce>")`; Sightline's answer
//! carries `HMAC-SHA256(token, "sightline server <nonce>")`. The key is the
//! token's text as the discovery file has it. So a program that took over
//! the port of a Sightline that crashed learns nothing it can use, and can't
//! pass itself off as Sightline.

use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};

use crate::{NONCE_HEX_LEN, Token};

/// Which end made a proof. One can't be passed off as the other's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Client,
    Server,
}

impl Side {
    fn message(self, nonce: &str) -> String {
        match self {
            Self::Client => format!("sightline client {nonce}"),
            Self::Server => format!("sightline server {nonce}"),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    if !text.len().is_multiple_of(2) {
        return None;
    }
    text.as_bytes()
        .chunks(2)
        .map(|p| Some(digit(p[0])? << 4 | digit(p[1])?))
        .collect()
}

/// A new random nonce, or `None` if the OS has no random numbers.
pub fn nonce() -> Option<String> {
    let mut bytes = [0u8; NONCE_HEX_LEN / 2];
    SystemRandom::new().fill(&mut bytes).ok()?;
    Some(hex(&bytes))
}

/// `side`'s proof for `nonce`.
pub fn sign(token: &Token, side: Side, nonce: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, token.0.as_bytes());
    hex(hmac::sign(&key, side.message(nonce).as_bytes()).as_ref())
}

/// Is `proof` the one `side` makes for `nonce` with this token? The
/// comparison is constant time. A nonce of another shape is refused.
pub fn verify(token: &Token, side: Side, nonce: &str, proof: &str) -> bool {
    let shape = nonce.len() == NONCE_HEX_LEN && unhex(nonce).is_some();
    let Some(proof) = unhex(proof).filter(|_| shape) else {
        return false;
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, token.0.as_bytes());
    hmac::verify(&key, side.message(nonce).as_bytes(), &proof).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proof_holds_for_its_side_nonce_and_token_only() {
        let (t, n) = (Token("a".repeat(64)), nonce().unwrap());
        assert_eq!(n.len(), NONCE_HEX_LEN);
        assert_ne!(Some(&n), nonce().as_ref());
        let p = sign(&t, Side::Client, &n);
        assert!(verify(&t, Side::Client, &n, &p));
        assert!(!verify(&t, Side::Server, &n, &p));
        assert!(!verify(&t, Side::Client, &nonce().unwrap(), &p));
        assert!(!verify(&Token("b".repeat(64)), Side::Client, &n, &p));
        for bad in [
            "",
            "zz",
            "a",
            &p[..62],
            &format!("{p}00"),
            &p.to_uppercase(),
        ] {
            assert!(!verify(&t, Side::Client, &n, bad), "{bad}");
        }
        // Another shape of nonce, even with the right proof for it.
        for n in ["", "ab", &"Z".repeat(NONCE_HEX_LEN)] {
            assert!(!verify(&t, Side::Client, n, &sign(&t, Side::Client, n)));
        }
    }

    /// RFC 4231 test case 2 has a printable key, so it checks the HMAC
    /// against the outside world.
    #[test]
    fn the_hmac_is_the_standard_one() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, b"Jefe");
        assert_eq!(
            hex(hmac::sign(&key, b"what do ya want for nothing?").as_ref()),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }
}
