//! Authentication as a GitHub App (spec §2.2): a JWT signed with the App's private key buys one
//! access token per installation, and an App has one installation per owner.

use std::collections::HashMap;

use anyhow::anyhow;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jiff::Timestamp;
use pult_core::forge::Result;
use rustls_pki_types::PrivateKeyDer;
use rustls_pki_types::pem::PemObject as _;
use serde::Deserialize;
use serde_json::json;

pub(crate) struct App {
    id: String,
    key: RsaKeyPair,
}

#[derive(Deserialize)]
pub(crate) struct Installation {
    pub(crate) id: u64,
    account: Option<Account>,
    /// `all`, or `selected` when the account picked single repositories.
    pub(crate) repository_selection: String,
    pub(crate) suspended_at: Option<Timestamp>,
}

#[derive(Deserialize)]
struct Account {
    /// Absent for an enterprise, which owns no repositories.
    login: Option<String>,
}

impl Installation {
    /// Login of the account, unless GitHub names none.
    pub(crate) fn owner(&self) -> Option<&str> {
        self.account.as_ref()?.login.as_deref()
    }

    pub(crate) fn is_of(&self, owner: &str) -> bool {
        self.owner().is_some_and(|o| o.eq_ignore_ascii_case(owner))
    }
}

/// `GET /app`.
#[derive(Deserialize)]
pub(crate) struct AppFacts {
    /// Its name in URLs; its bot is `<slug>[bot]`.
    pub(crate) slug: String,
}

#[derive(Deserialize)]
pub(crate) struct AccessToken {
    pub(crate) token: String,
}

/// How much of an owner's private data an identity is meant to see.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Coverage {
    /// Every repository, as far as pult can tell.
    Full,
    /// Only the repositories the owner selected for the App.
    Selected,
    /// None: the App is not installed there.
    Public,
}

/// What GitHub answered so far.
// shortcut: a token lives an hour and is not renewed; renew it once a connection outlives a
// command or one refresh of `pult serve`.
#[derive(Default)]
pub(crate) struct Installations {
    pub(crate) known: Option<Vec<Installation>>,
    pub(crate) tokens: HashMap<u64, String>,
    pub(crate) bot_login: Option<String>,
}

impl App {
    /// `id` is the client ID or the App ID, `pem` the private key as GitHub hands it out.
    pub(crate) fn new(id: &str, pem: &str) -> Result<Self> {
        // The parsers' errors are dropped, because they can quote the key.
        let key = match PrivateKeyDer::from_pem_slice(pem.as_bytes()) {
            Ok(PrivateKeyDer::Pkcs1(der)) => RsaKeyPair::from_der(der.secret_pkcs1_der()).ok(),
            Ok(PrivateKeyDer::Pkcs8(der)) => RsaKeyPair::from_pkcs8(der.secret_pkcs8_der()).ok(),
            _ => None,
        };
        Ok(Self {
            id: id.to_owned(),
            key: key.ok_or_else(|| anyhow!("the private key is not an RSA key in PEM format"))?,
        })
    }

    pub(crate) fn jwt(&self, now: Timestamp) -> Result<String> {
        let now = now.as_second();
        // GitHub allows 10 minutes at most and advises to backdate against clock drift.
        let claims = json!({"iat": now - 60, "exp": now + 540, "iss": self.id});
        let encode = |v: serde_json::Value| URL_SAFE_NO_PAD.encode(v.to_string());
        let mut jwt = format!(
            "{}.{}",
            encode(json!({"alg": "RS256", "typ": "JWT"})),
            encode(claims)
        );
        let mut signature = vec![0; self.key.public_modulus_len()];
        self.key
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                jwt.as_bytes(),
                &mut signature,
            )
            .map_err(|_| anyhow!("signing the JWT of the GitHub App failed"))?;
        jwt.push('.');
        URL_SAFE_NO_PAD.encode_string(signature, &mut jwt);
        Ok(jwt)
    }
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::encoding::AsDer as _;
    use aws_lc_rs::rsa::KeySize;
    use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};
    use base64::engine::general_purpose::STANDARD;

    use super::*;

    fn pem(label: &str, der: &[u8]) -> String {
        format!(
            "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
            STANDARD.encode(der)
        )
    }

    #[test]
    fn signs_a_jwt_github_accepts() {
        let key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        let pkcs8 = key.as_der().unwrap();
        let pkcs8 = pkcs8.as_ref();
        // PKCS#8 wraps the PKCS#1 key, the form GitHub hands out, in a 26-byte header.
        for pem in [
            pem("RSA PRIVATE KEY", &pkcs8[26..]),
            pem("PRIVATE KEY", pkcs8),
        ] {
            let app = App::new("Iv1.abc", &pem).unwrap();
            let jwt = app.jwt(Timestamp::from_second(1_000_000).unwrap()).unwrap();
            let (signed, signature) = jwt.rsplit_once('.').unwrap();
            UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, key.public_key().as_ref())
                .verify(
                    signed.as_bytes(),
                    &URL_SAFE_NO_PAD.decode(signature).unwrap(),
                )
                .unwrap();
            let parts: Vec<serde_json::Value> = signed
                .split('.')
                .map(|p| serde_json::from_slice(&URL_SAFE_NO_PAD.decode(p).unwrap()).unwrap())
                .collect();
            assert_eq!(parts[0], json!({"alg": "RS256", "typ": "JWT"}));
            assert_eq!(
                parts[1],
                json!({"iat": 999_940, "exp": 1_000_540, "iss": "Iv1.abc"})
            );
        }
    }

    #[test]
    fn a_bad_key_is_not_quoted() {
        for bad in [
            "s3cret",
            "-----BEGIN s3cret",
            &pem("PRIVATE KEY", b"s3cret"),
        ] {
            let e = App::new("1", bad).err().unwrap();
            assert!(!format!("{e:?}").contains("s3cret"), "{e:?}");
        }
    }
}
