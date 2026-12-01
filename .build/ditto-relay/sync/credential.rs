use anyhow::{Context, Result, anyhow};
use ring::{aead, hkdf};
use secp256k1::Keypair;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const PURPOSE: &[u8] = b"ditto relay umbrel NIP-42 signing key v1";

pub(super) struct Vault(aead::LessSafeKey);

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct SealedKey {
    nonce: [u8; 12],
    ciphertext: Vec<u8>,
}

impl Vault {
    pub(super) fn new(seed: &str) -> Self {
        let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, PURPOSE).extract(seed.as_bytes());
        let fields = [PURPOSE];
        let material = prk
            .expand(&fields, &aead::CHACHA20_POLY1305)
            .expect("valid key size");
        let mut bytes = Zeroizing::new([0; 32]);
        material.fill(bytes.as_mut()).expect("valid key size");
        Self(aead::LessSafeKey::new(
            aead::UnboundKey::new(&aead::CHACHA20_POLY1305, bytes.as_ref())
                .expect("valid key size"),
        ))
    }

    pub(super) fn seal(&self, secret: &[u8; 32]) -> Result<SealedKey> {
        let mut nonce = [0; 12];
        getrandom::fill(&mut nonce).context("could not generate credential nonce")?;
        let mut bytes = Zeroizing::new(*secret);
        let tag = self
            .0
            .seal_in_place_separate_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(PURPOSE),
                bytes.as_mut(),
            )
            .map_err(|_| anyhow!("could not encrypt relay credential"))?;
        let mut ciphertext = bytes.to_vec();
        ciphertext.extend_from_slice(tag.as_ref());
        Ok(SealedKey { nonce, ciphertext })
    }

    pub(super) fn open(&self, key: &SealedKey) -> Result<Keypair> {
        let mut bytes = Zeroizing::new(key.ciphertext.clone());
        let clear = self
            .0
            .open_in_place(
                aead::Nonce::assume_unique_for_key(key.nonce),
                aead::Aad::from(PURPOSE),
                bytes.as_mut_slice(),
            )
            .map_err(|_| anyhow!("saved relay key could not be decrypted on this Umbrel"))?;
        let mut secret = Zeroizing::new([0; 32]);
        if clear.len() != secret.len() {
            return Err(anyhow!("saved relay key has an invalid length"));
        }
        secret.copy_from_slice(clear);
        Keypair::from_secret_bytes(*secret).map_err(|_| anyhow!("saved relay key is invalid"))
    }
}
