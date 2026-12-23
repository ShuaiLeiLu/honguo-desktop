//! System-backed secure storage compatible with Electron `safeStorage`.
//!
//! The proxy password (and later the account session) is encrypted at rest
//! with a random master key held by the operating system credential store:
//!
//! - Windows: DPAPI (`CryptProtectData` / `CryptUnprotectData`).
//! - macOS: Keychain generic-password item (`Security.framework`).
//! - Linux: Secret Service via `libsecret` (loaded dynamically at runtime).
//!
//! Linux never falls back to a weak `basic_text` encoding: when the Secret
//! Service is unavailable `is_encryption_available()` returns `false` and the
//! store keeps the password in memory with the same warning as Electron.

use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use aes::Aes256;
use base64::Engine;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::sync::Mutex;

use crate::store::SafeStorage;
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
use crate::store::UnavailableSafeStorage;

const MAGIC: &[u8; 4] = b"HGSS";
const FORMAT_VERSION: u8 = 1;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 32;
const HEADER_LEN: usize = MAGIC.len() + 1 + NONCE_LEN;
const MASTER_KEY_LEN: usize = 32;

/// Service name used for the macOS Keychain item and Linux Secret Service schema.
pub const SECRET_SERVICE: &str = "com.hongguo.drama.safe-storage";
/// Keychain account / Secret Service attribute used for the master key.
pub const SECRET_KEY_ACCOUNT: &str = "master-key";

/// Key material provider. Implementations talk to an OS credential store.
pub trait MasterKeyStore: Send + Sync {
    fn load_key(&self) -> Result<Option<[u8; MASTER_KEY_LEN]>, String>;
    fn create_key(&self, key: &[u8; MASTER_KEY_LEN]) -> Result<(), String>;
    fn backend_name(&self) -> String;
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut block_key = [0u8; 64];
    if key.len() > 64 {
        let digest = Sha256::digest(key);
        block_key[..digest.len()].copy_from_slice(&digest);
    } else {
        block_key[..key.len()].copy_from_slice(key);
    }
    let mut inner_pad = [0x36u8; 64];
    let mut outer_pad = [0x5cu8; 64];
    for index in 0..64 {
        inner_pad[index] ^= block_key[index];
        outer_pad[index] ^= block_key[index];
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(data);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner_digest);
    outer.finalize().into()
}

fn derive_key(master: &[u8; MASTER_KEY_LEN], label: &[u8]) -> [u8; MASTER_KEY_LEN] {
    let mut hasher = Sha256::new();
    hasher.update(master);
    hasher.update(label);
    hasher.finalize().into()
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        difference |= a ^ b;
    }
    difference == 0
}

fn aes256_ctr_xor(key: &[u8; MASTER_KEY_LEN], nonce: &[u8; NONCE_LEN], data: &mut [u8]) {
    let cipher = Aes256::new(GenericArray::from_slice(key));
    let mut counter = [0u8; 16];
    counter[..NONCE_LEN].copy_from_slice(nonce);
    for chunk in data.chunks_mut(16) {
        let mut block = GenericArray::clone_from_slice(&counter);
        cipher.encrypt_block(&mut block);
        for (index, byte) in chunk.iter_mut().enumerate() {
            *byte ^= block[index];
        }
        let next = u32::from_be_bytes(counter[12..16].try_into().unwrap()).wrapping_add(1);
        counter[12..16].copy_from_slice(&next.to_be_bytes());
    }
}

pub fn encrypt_with_master_key(
    master: &[u8; MASTER_KEY_LEN],
    plaintext: &str,
) -> Result<Vec<u8>, String> {
    let enc_key = derive_key(master, b"enc");
    let mac_key = derive_key(master, b"mac");
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let mut ciphertext = plaintext.as_bytes().to_vec();
    aes256_ctr_xor(&enc_key, &nonce, &mut ciphertext);

    let mut output = Vec::with_capacity(HEADER_LEN + ciphertext.len() + TAG_LEN);
    output.extend_from_slice(MAGIC);
    output.push(FORMAT_VERSION);
    output.extend_from_slice(&nonce);
    output.extend_from_slice(&ciphertext);
    let tag = hmac_sha256(&mac_key, &output);
    output.extend_from_slice(&tag);
    Ok(output)
}

pub fn decrypt_with_master_key(
    master: &[u8; MASTER_KEY_LEN],
    sealed: &[u8],
) -> Result<String, String> {
    if sealed.len() < HEADER_LEN + TAG_LEN {
        return Err("密文长度无效".to_string());
    }
    if &sealed[..MAGIC.len()] != MAGIC || sealed[MAGIC.len()] != FORMAT_VERSION {
        return Err("密文格式无效".to_string());
    }
    let enc_key = derive_key(master, b"enc");
    let mac_key = derive_key(master, b"mac");
    let body_end = sealed.len() - TAG_LEN;
    let expected_tag = hmac_sha256(&mac_key, &sealed[..body_end]);
    if !constant_time_eq(&expected_tag, &sealed[body_end..]) {
        return Err("密文校验失败".to_string());
    }
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&sealed[MAGIC.len() + 1..HEADER_LEN]);
    let mut plaintext = sealed[HEADER_LEN..body_end].to_vec();
    aes256_ctr_xor(&enc_key, &nonce, &mut plaintext);
    String::from_utf8(plaintext).map_err(|_| "密文内容无效".to_string())
}

fn encode_key(key: &[u8; MASTER_KEY_LEN]) -> String {
    base64::engine::general_purpose::STANDARD.encode(key)
}

fn decode_key(encoded: &str) -> Result<[u8; MASTER_KEY_LEN], String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim().as_bytes())
        .map_err(|_| "系统安全存储中的密钥格式无效".to_string())?;
    if bytes.len() != MASTER_KEY_LEN {
        return Err("系统安全存储中的密钥长度无效".to_string());
    }
    let mut key = [0u8; MASTER_KEY_LEN];
    key.copy_from_slice(&bytes);
    Ok(key)
}

/// SafeStorage backed by an OS keychain holding a random master key.
pub struct KeychainSafeStorage {
    key_store: Box<dyn MasterKeyStore>,
    cached_key: Mutex<Option<[u8; MASTER_KEY_LEN]>>,
}

impl KeychainSafeStorage {
    pub fn new(key_store: Box<dyn MasterKeyStore>) -> Self {
        Self {
            key_store,
            cached_key: Mutex::new(None),
        }
    }

    fn cached(&self) -> Option<[u8; MASTER_KEY_LEN]> {
        *self
            .cached_key
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn cache(&self, key: [u8; MASTER_KEY_LEN]) {
        let mut guard = self
            .cached_key
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(key);
    }

    fn load_or_create_key(&self) -> Result<[u8; MASTER_KEY_LEN], String> {
        if let Some(key) = self.cached() {
            return Ok(key);
        }
        if let Some(key) = self.key_store.load_key()? {
            self.cache(key);
            return Ok(key);
        }
        let mut generated = [0u8; MASTER_KEY_LEN];
        OsRng.fill_bytes(&mut generated);
        self.key_store.create_key(&generated)?;
        // Another process may have created the key first; reload so both
        // processes converge on whichever key the credential store kept.
        let actual = self.key_store.load_key()?.unwrap_or(generated);
        self.cache(actual);
        Ok(actual)
    }
}

impl SafeStorage for KeychainSafeStorage {
    fn is_encryption_available(&self) -> bool {
        if self.cached().is_some() {
            return true;
        }
        match self.key_store.load_key() {
            Ok(Some(key)) => {
                self.cache(key);
                true
            }
            Ok(None) => true,
            Err(_) => false,
        }
    }

    fn selected_storage_backend(&self) -> Option<String> {
        Some(self.key_store.backend_name())
    }

    fn encrypt_string(&self, plaintext: &str) -> Result<Vec<u8>, String> {
        let key = self.load_or_create_key()?;
        encrypt_with_master_key(&key, plaintext)
    }

    fn decrypt_string(&self, ciphertext: &[u8]) -> Result<String, String> {
        let key = self.load_or_create_key()?;
        decrypt_with_master_key(&key, ciphertext)
    }
}

#[cfg(target_os = "linux")]
mod linux_secret {
    use super::{decode_key, encode_key, MasterKeyStore, MASTER_KEY_LEN};
    use std::ffi::{c_char, c_int, c_void, CStr, CString};
    use std::ptr;
    use std::sync::OnceLock;

    #[repr(C)]
    struct GError {
        domain: u32,
        code: c_int,
        message: *mut c_char,
    }

    type SchemaNew =
        unsafe extern "C" fn(*const c_char, c_int, *const c_char, c_int, ...) -> *mut c_void;
    type StoreSync = unsafe extern "C" fn(
        *const c_void,
        *const c_char,
        *const c_char,
        *const c_char,
        *mut c_void,
        *mut *mut GError,
        ...
    ) -> c_int;
    type LookupSync =
        unsafe extern "C" fn(*const c_void, *mut c_void, *mut *mut GError, ...) -> *mut c_char;
    type PasswordFree = unsafe extern "C" fn(*mut c_char);
    type GErrorFree = unsafe extern "C" fn(*mut GError);

    struct Api {
        schema: usize,
        store_sync: StoreSync,
        lookup_sync: LookupSync,
        password_free: PasswordFree,
        g_error_free: Option<GErrorFree>,
    }

    unsafe impl Send for Api {}
    unsafe impl Sync for Api {}

    fn open_library(names: &[&str]) -> *mut c_void {
        for name in names {
            let Ok(c_name) = CString::new(*name) else {
                continue;
            };
            let handle =
                unsafe { libc::dlopen(c_name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if !handle.is_null() {
                return handle;
            }
        }
        ptr::null_mut()
    }

    unsafe fn load_symbol<T: Copy>(handle: *mut c_void, name: &str) -> Result<T, String> {
        let c_name = CString::new(name).map_err(|e| e.to_string())?;
        let symbol = unsafe { libc::dlsym(handle, c_name.as_ptr()) };
        if symbol.is_null() {
            return Err(format!("libsecret 缺少符号 {name}"));
        }
        Ok(unsafe { std::mem::transmute_copy(&symbol) })
    }

    impl Api {
        fn load() -> Result<Self, String> {
            let secret_handle = open_library(&["libsecret-1.so.0", "libsecret-1.so"]);
            if secret_handle.is_null() {
                return Err("未找到 libsecret-1".to_string());
            }
            let glib_handle = open_library(&["libglib-2.0.so.0", "libglib-2.0.so"]);
            let schema_new: SchemaNew = unsafe { load_symbol(secret_handle, "secret_schema_new")? };
            let store_sync: StoreSync =
                unsafe { load_symbol(secret_handle, "secret_password_store_sync")? };
            let lookup_sync: LookupSync =
                unsafe { load_symbol(secret_handle, "secret_password_lookup_sync")? };
            let password_free: PasswordFree =
                unsafe { load_symbol(secret_handle, "secret_password_free")? };
            let g_error_free = if glib_handle.is_null() {
                None
            } else {
                unsafe { load_symbol::<GErrorFree>(glib_handle, "g_error_free").ok() }
            };
            let schema_name = CString::new(super::SECRET_SERVICE).map_err(|e| e.to_string())?;
            let attribute_name = CString::new("key").map_err(|e| e.to_string())?;
            // SECRET_SCHEMA_NONE = 0, SECRET_SCHEMA_ATTRIBUTE_STRING = 0.
            let schema = unsafe {
                schema_new(
                    schema_name.as_ptr(),
                    0,
                    attribute_name.as_ptr(),
                    0,
                    ptr::null::<c_char>(),
                )
            };
            if schema.is_null() {
                return Err("无法创建 Secret Service schema".to_string());
            }
            Ok(Self {
                schema: schema as usize,
                store_sync,
                lookup_sync,
                password_free,
                g_error_free,
            })
        }

        fn take_error(&self, error: *mut GError) -> String {
            if error.is_null() {
                return "系统安全存储不可用".to_string();
            }
            let message = unsafe {
                if (*error).message.is_null() {
                    "系统安全存储不可用".to_string()
                } else {
                    CStr::from_ptr((*error).message)
                        .to_string_lossy()
                        .into_owned()
                }
            };
            if let Some(free) = self.g_error_free {
                unsafe { free(error) };
            }
            message
        }

        fn store(&self, encoded_key: &str) -> Result<(), String> {
            let label = CString::new("红果短剧安全存储").map_err(|e| e.to_string())?;
            let password = CString::new(encoded_key).map_err(|e| e.to_string())?;
            let attribute_name = CString::new("key").map_err(|e| e.to_string())?;
            let attribute_value =
                CString::new(super::SECRET_KEY_ACCOUNT).map_err(|e| e.to_string())?;
            let mut error: *mut GError = ptr::null_mut();
            let stored = unsafe {
                (self.store_sync)(
                    self.schema as *const c_void,
                    ptr::null(),
                    label.as_ptr(),
                    password.as_ptr(),
                    ptr::null_mut(),
                    &mut error,
                    attribute_name.as_ptr(),
                    attribute_value.as_ptr(),
                    ptr::null::<c_char>(),
                )
            };
            if stored != 0 {
                Ok(())
            } else {
                Err(self.take_error(error))
            }
        }

        fn lookup(&self) -> Result<Option<String>, String> {
            let attribute_name = CString::new("key").map_err(|e| e.to_string())?;
            let attribute_value =
                CString::new(super::SECRET_KEY_ACCOUNT).map_err(|e| e.to_string())?;
            let mut error: *mut GError = ptr::null_mut();
            let result = unsafe {
                (self.lookup_sync)(
                    self.schema as *const c_void,
                    ptr::null_mut(),
                    &mut error,
                    attribute_name.as_ptr(),
                    attribute_value.as_ptr(),
                    ptr::null::<c_char>(),
                )
            };
            if result.is_null() {
                if error.is_null() {
                    return Ok(None);
                }
                return Err(self.take_error(error));
            }
            let value = unsafe { CStr::from_ptr(result).to_string_lossy().into_owned() };
            unsafe { (self.password_free)(result) };
            Ok(Some(value))
        }
    }

    fn api() -> Result<&'static Api, String> {
        static API: OnceLock<Result<Api, String>> = OnceLock::new();
        API.get_or_init(Api::load)
            .as_ref()
            .map_err(|error| error.clone())
    }

    pub struct LibSecretKeyStore;

    impl MasterKeyStore for LibSecretKeyStore {
        fn load_key(&self) -> Result<Option<[u8; MASTER_KEY_LEN]>, String> {
            let api = api()?;
            match api.lookup()? {
                Some(encoded) => decode_key(&encoded).map(Some),
                None => Ok(None),
            }
        }

        fn create_key(&self, key: &[u8; MASTER_KEY_LEN]) -> Result<(), String> {
            let api = api()?;
            api.store(&encode_key(key))
        }

        fn backend_name(&self) -> String {
            "secret_service".to_string()
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_keychain {
    use super::{MasterKeyStore, MASTER_KEY_LEN, SECRET_KEY_ACCOUNT, SECRET_SERVICE};
    use std::ffi::{c_char, c_long, c_void, CString};
    use std::ptr;

    type CFTypeRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFDataRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CFIndex = c_long;
    type OSStatus = i32;

    #[repr(C)]
    struct OpaqueCallbacks {
        _private: [u8; 64],
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFBooleanTrue: CFTypeRef;
        static kCFTypeDictionaryKeyCallBacks: OpaqueCallbacks;
        static kCFTypeDictionaryValueCallBacks: OpaqueCallbacks;
        fn CFStringCreateWithCString(
            allocator: CFAllocatorRef,
            string: *const c_char,
            encoding: u32,
        ) -> CFStringRef;
        fn CFDataCreate(allocator: CFAllocatorRef, bytes: *const u8, length: CFIndex) -> CFDataRef;
        fn CFDataGetBytePtr(data: CFDataRef) -> *const u8;
        fn CFDataGetLength(data: CFDataRef) -> CFIndex;
        fn CFDictionaryCreate(
            allocator: CFAllocatorRef,
            keys: *const CFTypeRef,
            values: *const CFTypeRef,
            num_values: CFIndex,
            key_callbacks: *const OpaqueCallbacks,
            value_callbacks: *const OpaqueCallbacks,
        ) -> CFDictionaryRef;
        fn CFRelease(value: CFTypeRef);
    }

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecClass: CFStringRef;
        static kSecClassGenericPassword: CFStringRef;
        static kSecAttrService: CFStringRef;
        static kSecAttrAccount: CFStringRef;
        static kSecValueData: CFStringRef;
        static kSecReturnData: CFStringRef;
        static kSecMatchLimit: CFStringRef;
        static kSecMatchLimitOne: CFStringRef;
        fn SecItemAdd(attributes: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
        fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
        fn SecItemUpdate(query: CFDictionaryRef, attributes: CFDictionaryRef) -> OSStatus;
    }

    const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300; // errSecItemNotFound
    const ERR_SEC_DUPLICATE_ITEM: OSStatus = -25299; // errSecDuplicateItem
    const UTF8_ENCODING: u32 = 0x0800_0100; // kCFStringEncodingUTF8

    unsafe fn cf_string(value: &str) -> Result<CFStringRef, String> {
        let text = CString::new(value).map_err(|e| e.to_string())?;
        let string =
            unsafe { CFStringCreateWithCString(ptr::null(), text.as_ptr(), UTF8_ENCODING) };
        if string.is_null() {
            Err("无法创建钥匙串字符串".to_string())
        } else {
            Ok(string)
        }
    }

    unsafe fn make_dictionary(
        keys: &[CFTypeRef],
        values: &[CFTypeRef],
    ) -> Result<CFDictionaryRef, String> {
        let dictionary = unsafe {
            CFDictionaryCreate(
                ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                keys.len() as CFIndex,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            )
        };
        if dictionary.is_null() {
            Err("无法创建钥匙串查询".to_string())
        } else {
            Ok(dictionary)
        }
    }

    // Holds the temporary CF objects referenced by a dictionary so callers can
    // release them after the Security call completes.
    struct TempObjects(Vec<CFTypeRef>);

    impl Drop for TempObjects {
        fn drop(&mut self) {
            for value in self.0.drain(..) {
                if !value.is_null() {
                    unsafe { CFRelease(value) };
                }
            }
        }
    }

    fn load_key_bytes() -> Result<Option<[u8; MASTER_KEY_LEN]>, String> {
        unsafe {
            let service = cf_string(SECRET_SERVICE)?;
            let account = cf_string(SECRET_KEY_ACCOUNT)?;
            let temps = TempObjects(vec![service, account]);
            let keys = [
                kSecClass,
                kSecAttrService,
                kSecAttrAccount,
                kSecReturnData,
                kSecMatchLimit,
            ];
            let values = [
                kSecClassGenericPassword,
                service,
                account,
                kCFBooleanTrue,
                kSecMatchLimitOne,
            ];
            let query = make_dictionary(&keys, &values)?;
            let mut result: CFTypeRef = ptr::null();
            let status = SecItemCopyMatching(query, &mut result);
            CFRelease(query);
            if status == ERR_SEC_ITEM_NOT_FOUND {
                return Ok(None);
            }
            if status != 0 || result.is_null() {
                if !result.is_null() {
                    CFRelease(result);
                }
                return Err(format!("钥匙串读取失败（错误 {status}）"));
            }
            let data = result as CFDataRef;
            let length = CFDataGetLength(data);
            let pointer = CFDataGetBytePtr(data);
            let mut key = [0u8; MASTER_KEY_LEN];
            let valid = length == MASTER_KEY_LEN as CFIndex && !pointer.is_null();
            if valid {
                std::ptr::copy_nonoverlapping(pointer, key.as_mut_ptr(), MASTER_KEY_LEN);
            }
            CFRelease(result);
            if !valid {
                return Err("钥匙串中的安全存储密钥长度无效".to_string());
            }
            Ok(Some(key))
        }
    }

    fn create_key_bytes(key: &[u8; MASTER_KEY_LEN]) -> Result<(), String> {
        unsafe {
            let service = cf_string(SECRET_SERVICE)?;
            let account = cf_string(SECRET_KEY_ACCOUNT)?;
            let data = CFDataCreate(ptr::null(), key.as_ptr(), MASTER_KEY_LEN as CFIndex);
            if data.is_null() {
                CFRelease(service);
                CFRelease(account);
                return Err("无法创建钥匙串数据".to_string());
            }
            let temps = TempObjects(vec![service, account, data]);
            let keys = [kSecClass, kSecAttrService, kSecAttrAccount, kSecValueData];
            let values = [kSecClassGenericPassword, service, account, data];
            let attributes = make_dictionary(&keys, &values)?;
            let status = SecItemAdd(attributes, ptr::null_mut());
            CFRelease(attributes);
            if status == 0 {
                return Ok(());
            }
            if status != ERR_SEC_DUPLICATE_ITEM {
                return Err(format!("钥匙串保存失败（错误 {status}）"));
            }
            let query_keys = [kSecClass, kSecAttrService, kSecAttrAccount];
            let query_values = [kSecClassGenericPassword, service, account];
            let query = make_dictionary(&query_keys, &query_values)?;
            let update_keys = [kSecValueData];
            let update_values = [data];
            let update = make_dictionary(&update_keys, &update_values)?;
            let update_status = SecItemUpdate(query, update);
            CFRelease(query);
            CFRelease(update);
            if update_status == 0 {
                Ok(())
            } else {
                Err(format!("钥匙串更新失败（错误 {update_status}）"))
            }
        }
    }

    pub struct MacKeychainStore;

    impl MasterKeyStore for MacKeychainStore {
        fn load_key(&self) -> Result<Option<[u8; MASTER_KEY_LEN]>, String> {
            load_key_bytes()
        }

        fn create_key(&self, key: &[u8; MASTER_KEY_LEN]) -> Result<(), String> {
            create_key_bytes(key)
        }

        fn backend_name(&self) -> String {
            "keychain".to_string()
        }
    }
}

#[cfg(target_os = "windows")]
mod windows_dpapi {
    use crate::store::SafeStorage;
    use std::ffi::c_void;
    use std::ptr;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            data_in: *const DataBlob,
            data_description: *const u16,
            optional_entropy: *const c_void,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            data_in: *const DataBlob,
            description_out: *mut *mut u16,
            optional_entropy: *const c_void,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    pub struct DpapiSafeStorage;

    impl SafeStorage for DpapiSafeStorage {
        fn is_encryption_available(&self) -> bool {
            true
        }

        fn selected_storage_backend(&self) -> Option<String> {
            Some("dpapi".to_string())
        }

        fn encrypt_string(&self, plaintext: &str) -> Result<Vec<u8>, String> {
            let bytes = plaintext.as_bytes();
            if bytes.len() > u32::MAX as usize {
                return Err("代理密码过长".to_string());
            }
            let input = DataBlob {
                cb_data: bytes.len() as u32,
                pb_data: bytes.as_ptr() as *mut u8,
            };
            let mut output = DataBlob {
                cb_data: 0,
                pb_data: ptr::null_mut(),
            };
            let success = unsafe {
                CryptProtectData(
                    &input,
                    ptr::null(),
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            };
            if success == 0 {
                return Err(format!(
                    "系统凭据加密失败：{}",
                    std::io::Error::last_os_error()
                ));
            }
            let sealed = if output.pb_data.is_null() || output.cb_data == 0 {
                Vec::new()
            } else {
                unsafe { std::slice::from_raw_parts(output.pb_data, output.cb_data as usize) }
                    .to_vec()
            };
            unsafe { LocalFree(output.pb_data as *mut c_void) };
            if sealed.is_empty() {
                Err("系统凭据加密失败".to_string())
            } else {
                Ok(sealed)
            }
        }

        fn decrypt_string(&self, ciphertext: &[u8]) -> Result<String, String> {
            if ciphertext.is_empty() || ciphertext.len() > u32::MAX as usize {
                return Err("密文长度无效".to_string());
            }
            let input = DataBlob {
                cb_data: ciphertext.len() as u32,
                pb_data: ciphertext.as_ptr() as *mut u8,
            };
            let mut output = DataBlob {
                cb_data: 0,
                pb_data: ptr::null_mut(),
            };
            let success = unsafe {
                CryptUnprotectData(
                    &input,
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            };
            if success == 0 {
                return Err(format!(
                    "系统凭据解密失败：{}",
                    std::io::Error::last_os_error()
                ));
            }
            let bytes = if output.pb_data.is_null() || output.cb_data == 0 {
                Vec::new()
            } else {
                unsafe { std::slice::from_raw_parts(output.pb_data, output.cb_data as usize) }
                    .to_vec()
            };
            unsafe { LocalFree(output.pb_data as *mut c_void) };
            String::from_utf8(bytes).map_err(|_| "密文内容无效".to_string())
        }
    }
}

/// Create the native system-backed `SafeStorage` for the current platform.
pub fn system_safe_storage() -> Box<dyn SafeStorage> {
    #[cfg(target_os = "windows")]
    {
        Box::new(windows_dpapi::DpapiSafeStorage)
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(KeychainSafeStorage::new(Box::new(
            macos_keychain::MacKeychainStore,
        )))
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(KeychainSafeStorage::new(Box::new(
            linux_secret::LibSecretKeyStore,
        )))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        Box::new(UnavailableSafeStorage)
    }
}

/// True when the platform has a real system credential store (never plaintext).
pub fn system_safe_storage_available() -> bool {
    system_safe_storage().is_encryption_available()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use serde_json::json;
    use std::fs;
    use std::sync::Arc;

    #[derive(Default)]
    struct MemoryState {
        key: Option<[u8; MASTER_KEY_LEN]>,
        available: bool,
        fail_create: bool,
        writes: usize,
    }

    struct MemoryKeyStore(Arc<Mutex<MemoryState>>);

    impl MasterKeyStore for MemoryKeyStore {
        fn load_key(&self) -> Result<Option<[u8; MASTER_KEY_LEN]>, String> {
            let state = self.0.lock().unwrap();
            if !state.available {
                return Err("keyring unavailable".to_string());
            }
            Ok(state.key)
        }

        fn create_key(&self, key: &[u8; MASTER_KEY_LEN]) -> Result<(), String> {
            let mut state = self.0.lock().unwrap();
            if !state.available {
                return Err("keyring unavailable".to_string());
            }
            if state.fail_create {
                return Err("keyring write denied".to_string());
            }
            if state.key.is_none() {
                state.key = Some(*key);
                state.writes += 1;
            }
            Ok(())
        }

        fn backend_name(&self) -> String {
            "memory_keyring".to_string()
        }
    }

    fn memory_storage() -> (KeychainSafeStorage, Arc<Mutex<MemoryState>>) {
        let state = Arc::new(Mutex::new(MemoryState {
            available: true,
            ..Default::default()
        }));
        (
            KeychainSafeStorage::new(Box::new(MemoryKeyStore(state.clone()))),
            state,
        )
    }

    #[test]
    fn encrypts_and_decrypts_roundtrip_without_leaking_plaintext() {
        let (storage, state) = memory_storage();
        assert!(storage.is_encryption_available());
        assert_eq!(
            storage.selected_storage_backend().as_deref(),
            Some("memory_keyring")
        );
        let sealed = storage.encrypt_string("proxy-secret-密码").unwrap();
        assert!(!sealed.windows(6).any(|w| w == b"proxy-"));
        assert_ne!(sealed, b"proxy-secret-\xe5\xaf\x86\xe7\xa0\x81");
        assert_eq!(
            storage.decrypt_string(&sealed).unwrap(),
            "proxy-secret-密码"
        );
        assert_eq!(state.lock().unwrap().writes, 1);
        // Encryption is randomized.
        let sealed_again = storage.encrypt_string("proxy-secret-密码").unwrap();
        assert_ne!(sealed, sealed_again);
        assert_eq!(
            storage.decrypt_string(&sealed_again).unwrap(),
            "proxy-secret-密码"
        );
        assert_eq!(state.lock().unwrap().writes, 1);
    }

    #[test]
    fn restart_reuses_the_persisted_master_key_and_detects_tampering() {
        let (storage, state) = memory_storage();
        let sealed = storage.encrypt_string("restart-secret").unwrap();
        let key_backup = state.lock().unwrap().key.unwrap();

        // Simulate app restart with a fresh SafeStorage sharing the OS keychain.
        let restarted = KeychainSafeStorage::new(Box::new(MemoryKeyStore(state.clone())));
        assert_eq!(restarted.decrypt_string(&sealed).unwrap(), "restart-secret");

        let mut tampered = sealed.clone();
        tampered[HEADER_LEN] ^= 0x01;
        assert!(restarted.decrypt_string(&tampered).is_err());
        let mut truncated = sealed.clone();
        truncated.truncate(HEADER_LEN + TAG_LEN - 1);
        assert!(restarted.decrypt_string(&truncated).is_err());

        // A different keychain master key cannot decrypt old ciphertext.
        state.lock().unwrap().key = Some([9u8; MASTER_KEY_LEN]);
        let other = KeychainSafeStorage::new(Box::new(MemoryKeyStore(state.clone())));
        assert!(other.decrypt_string(&sealed).is_err());
        assert_eq!(key_backup.len(), MASTER_KEY_LEN);
    }

    #[test]
    fn unavailable_system_store_reports_unavailable_and_does_not_encrypt() {
        let state = Arc::new(Mutex::new(MemoryState {
            available: false,
            ..Default::default()
        }));
        let storage = KeychainSafeStorage::new(Box::new(MemoryKeyStore(state)));
        assert!(!storage.is_encryption_available());
        assert!(storage.encrypt_string("x").is_err());
        assert!(storage.decrypt_string(b"HGSS").is_err());
    }

    #[test]
    fn store_roundtrip_survives_restart_using_system_keychain_and_clears() {
        let directory = std::env::temp_dir().join(format!(
            "hg-secret-store-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&directory).unwrap();
        let file = directory.join("data.json");
        let state = Arc::new(Mutex::new(MemoryState {
            available: true,
            ..Default::default()
        }));

        let mut store = Store::new();
        store
            .init(
                &file,
                Some(Box::new(KeychainSafeStorage::new(Box::new(
                    MemoryKeyStore(state.clone()),
                )))),
                None,
                None,
            )
            .unwrap();
        store
            .save_settings(
                &json!({"root": "/fixture-downloads", "proxy_password": "system-secret"}),
                false,
            )
            .unwrap();
        let raw = fs::read_to_string(&file).unwrap();
        assert!(!raw.contains("system-secret"));
        assert!(raw.contains("proxy_password_ciphertext"));

        let mut restarted = Store::new();
        restarted
            .init(
                &file,
                Some(Box::new(KeychainSafeStorage::new(Box::new(
                    MemoryKeyStore(state),
                )))),
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            restarted.get_settings().unwrap()["proxy_password"],
            "system-secret"
        );
        let settings = restarted.get_settings().unwrap();
        restarted.save_settings(&settings, true).unwrap();
        assert_ne!(
            restarted.get_settings().unwrap()["proxy_password_set"],
            true
        );
        assert!(!fs::read_to_string(&file)
            .unwrap()
            .contains("proxy_password_ciphertext"));
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn default_system_backend_never_panics_and_never_uses_basic_text() {
        let storage = system_safe_storage();
        let backend = storage.selected_storage_backend();
        assert_ne!(backend.as_deref(), Some("basic_text"));
        let available = storage.is_encryption_available();
        if !available {
            assert!(storage.encrypt_string("probe").is_err());
        } else {
            let sealed = storage.encrypt_string("probe-secret").unwrap();
            assert_eq!(storage.decrypt_string(&sealed).unwrap(), "probe-secret");
        }
    }
}
