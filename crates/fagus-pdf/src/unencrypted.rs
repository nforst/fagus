//! What writing and signing a PDF use of encryption (encrypt.rs), in a build without the feature
//! `encrypt`: an encryptor and passwords of which there is no value, so that no PDF is encrypted
//! and the code that would encrypt is never reached. An encrypted PDF cannot be signed then.

/// Stands in for the encryptor of encrypt.rs; there is none.
pub(crate) enum Encryptor {}

impl Encryptor {
    #[cfg(feature = "sign")]
    pub(crate) fn owner(&self) -> bool {
        match *self {}
    }

    #[cfg(feature = "sign")]
    pub(crate) fn key(&self) -> &[u8; 32] {
        match *self {}
    }

    pub(crate) fn dictionary(&self) -> &str {
        match *self {}
    }

    pub(crate) fn encrypt(&mut self, _data: &[u8]) -> Option<Vec<u8>> {
        match *self {}
    }

    pub(crate) fn encrypt_strings(&mut self, _object: &[u8]) -> Option<Vec<u8>> {
        match *self {}
    }
}

/// Stands in for the passwords of encrypt.rs; there are none.
#[cfg(feature = "sign")]
pub(crate) enum Encryption {}

/// Without an encryptor no PDF has a file key, so nothing is decrypted.
#[cfg(feature = "sign")]
pub(crate) fn decrypt(_key: &[u8; 32], _data: &[u8]) -> Option<Vec<u8>> {
    None
}
