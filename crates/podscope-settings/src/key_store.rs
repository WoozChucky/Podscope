//! API keys in Windows Credential Manager, where they are encrypted for the
//! signed-in user and are not part of the settings file.

/// Where keys are kept. Tests use a map instead.
pub(crate) trait KeyStore {
    /// `None` when there is no such key.
    fn read(&self, name: &str) -> Result<Option<String>, String>;
    /// Save a key, or remove it when `key` is empty.
    fn write(&self, name: &str, key: &str) -> Result<(), String>;
}

pub(crate) struct CredentialManager;

#[cfg(windows)]
mod windows {
    use std::io;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_MAX_CREDENTIAL_BLOB_SIZE,
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    use super::{CredentialManager, KeyStore};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn last_error() -> Option<io::Error> {
        let error = io::Error::last_os_error();
        (error.raw_os_error() != Some(ERROR_NOT_FOUND as i32)).then_some(error)
    }

    impl KeyStore for CredentialManager {
        fn read(&self, name: &str) -> Result<Option<String>, String> {
            let target = wide(name);
            let mut found: *mut CREDENTIALW = null_mut();
            // SAFETY: `target` is NUL-terminated and outlives the call, and
            // `found` is only used when the call reports success.
            if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) } == 0 {
                return match last_error() {
                    Some(e) => Err(format!("Windows Credential Manager: {e}")),
                    None => Ok(None),
                };
            }
            // SAFETY: on success `found` points to a credential whose blob has
            // the given size. The bytes are copied before it is freed, once.
            let bytes = unsafe {
                let credential = &*found;
                let bytes = if credential.CredentialBlobSize == 0 {
                    Vec::new()
                } else {
                    std::slice::from_raw_parts(
                        credential.CredentialBlob,
                        credential.CredentialBlobSize as usize,
                    )
                    .to_vec()
                };
                CredFree(found.cast());
                bytes
            };
            String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| "Windows Credential Manager: the saved key is not text".to_string())
        }

        fn write(&self, name: &str, key: &str) -> Result<(), String> {
            let mut target = wide(name);
            if key.is_empty() {
                // SAFETY: `target` is NUL-terminated and outlives the call.
                let deleted = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
                return match (deleted, last_error()) {
                    (0, Some(e)) => Err(format!("Windows Credential Manager: {e}")),
                    _ => Ok(()),
                };
            }
            if key.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
                return Err(format!(
                    "The key is too long: Windows Credential Manager keeps up to \
                     {CRED_MAX_CREDENTIAL_BLOB_SIZE} bytes."
                ));
            }
            let mut user = wide("Podscope");
            let mut blob = key.as_bytes().to_vec();
            let credential = CREDENTIALW {
                Type: CRED_TYPE_GENERIC,
                TargetName: target.as_mut_ptr(),
                UserName: user.as_mut_ptr(),
                CredentialBlobSize: blob.len() as u32,
                CredentialBlob: blob.as_mut_ptr(),
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                ..Default::default()
            };
            // SAFETY: every pointer in `credential` is to a buffer that
            // outlives the call, which copies what it needs.
            if unsafe { CredWriteW(&credential, 0) } == 0 {
                let error = io::Error::last_os_error();
                return Err(format!("Windows Credential Manager: {error}"));
            }
            Ok(())
        }
    }
}

#[cfg(not(windows))]
impl KeyStore for CredentialManager {
    fn read(&self, _name: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn write(&self, _name: &str, key: &str) -> Result<(), String> {
        if key.is_empty() {
            Ok(())
        } else {
            Err("Keys can only be saved on Windows. Set PODSCOPE_AI_API_KEY instead.".to_string())
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::{CredentialManager, KeyStore};

    #[test]
    fn keys_are_saved_replaced_and_removed() {
        let store = CredentialManager;
        let name = format!("Podscope test {}", std::process::id());
        assert_eq!(store.read(&name), Ok(None));
        store.write(&name, "").unwrap();
        store.write(&name, "first").unwrap();
        store.write(&name, "sécond").unwrap();
        let saved = store.read(&name);
        store.write(&name, "").unwrap();
        assert_eq!(saved, Ok(Some("sécond".to_string())));
        assert_eq!(store.read(&name), Ok(None));
        assert!(store.write(&name, &"k".repeat(2561)).is_err());
    }
}
