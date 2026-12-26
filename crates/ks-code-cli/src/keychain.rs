//! The Mac's Keychain as [`Entries`], straight through the Security framework: gpui cannot read a note, always asks
//! for the secret with it, and changes an entry instead of making it anew, which leaves it to the build that made it.

use std::process::{Command, Stdio};
use std::ptr::{self, NonNull};
use std::sync::{Mutex, OnceLock, PoisonError};

use objc2_core_foundation::{CFArray, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, kCFBooleanTrue};
use objc2_security::{
    SecCSFlags, SecCode, SecItemAdd, SecItemCopyMatching, SecItemDelete, SecRequirement, SecStaticCode, errSecAuthFailed, errSecDuplicateItem,
    errSecInteractionNotAllowed, errSecInteractionRequired, errSecItemNotFound, errSecSuccess, errSecUserCanceled, kSecAttrAccount, kSecAttrComment,
    kSecAttrServer, kSecClass, kSecClassInternetPassword, kSecCodeInfoUnique, kSecMatchLimit, kSecMatchLimitAll, kSecReturnAttributes, kSecReturnData,
    kSecGuestAttributePid, kSecValueData,
};
use zeroize::{Zeroize, Zeroizing};

use crate::own_key::{Entries, Failure, is_ours};
use crate::settings::APP_NAME;

/// The person's own keychain.
pub struct Keychain;

/// Whether the system may ask is one switch for the whole process, so one call at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Runs `call`. Without `ask` a question becomes an error instead of a window.
fn with_questions<T>(ask: bool, call: impl FnOnce() -> T) -> T {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    #[allow(deprecated)]
    let allow = |on| {
        // SAFETY: a switch of this process, with no memory behind it.
        unsafe { objc2_security::SecKeychain::set_user_interaction_allowed(on) }
    };
    allow(ask);
    let result = call();
    allow(true);
    result
}

fn failure(status: i32, ask: bool) -> Failure {
    #[allow(non_upper_case_globals)]
    match status {
        errSecInteractionNotAllowed | errSecInteractionRequired | errSecAuthFailed if !ask => Failure::Asks,
        errSecUserCanceled | errSecAuthFailed if ask => Failure::Denied,
        _ => Failure::Other(format!("Keychain error {status}")),
    }
}

/// The system's own copy of a key: wiped before it is given back.
struct Wiped(CFRetained<CFData>);

impl Drop for Wiped {
    fn drop(&mut self) {
        let length = usize::try_from(self.0.length()).unwrap_or(0);
        if length > 0 {
            // SAFETY: the bytes belong to this object, which is freed right after and which nobody else has.
            unsafe { std::slice::from_raw_parts_mut(self.0.byte_ptr().cast_mut(), length) }.zeroize();
        }
    }
}

type Pairs<'a> = [(&'a CFString, &'a CFType)];

fn dictionary(pairs: &Pairs<'_>) -> CFRetained<CFDictionary<CFString, CFType>> {
    let (keys, values): (Vec<_>, Vec<_>) = pairs.iter().copied().unzip();
    CFDictionary::from_slices(&keys, &values)
}

fn guarded(name: &str) -> Result<CFRetained<CFString>, Failure> {
    if is_ours(name) { Ok(CFString::from_str(name)) } else { Err(Failure::Other("not an entry of this app".into())) }
}

fn yes() -> &'static CFType {
    // SAFETY: a constant of Core Foundation.
    unsafe { kCFBooleanTrue }.expect("a constant")
}

/// What the Keychain has for this search; `None` when nothing fits.
fn search(pairs: &Pairs<'_>, ask: bool) -> Result<Option<CFRetained<CFType>>, Failure> {
    let query = dictionary(pairs);
    let mut found: *const CFType = ptr::null();
    // SAFETY: the query maps the framework's keys to values of their kinds, and `found` is where the answer is put.
    let status = with_questions(ask, || unsafe { SecItemCopyMatching(query.as_opaque(), &mut found) });
    match status {
        s if s == errSecSuccess => Ok(NonNull::new(found.cast_mut()).map(|found| {
            // SAFETY: the call follows the Create rule, so this reference is ours.
            unsafe { CFRetained::from_raw(found) }
        })),
        s if s == errSecItemNotFound => Ok(None),
        s => Err(failure(s, ask)),
    }
}

/// One text among the attributes of an entry.
fn text(attributes: &CFDictionary, key: &CFString) -> Option<String> {
    // SAFETY: the Keychain answers with a dictionary of CF objects; the value is checked below.
    let attributes = unsafe { attributes.cast_unchecked::<CFString, CFType>() };
    attributes.get(key)?.downcast::<CFString>().ok().map(|t| t.to_string())
}

impl Entries for Keychain {
    fn note(&self, name: &str) -> Result<Option<String>, Failure> {
        let name = guarded(name)?;
        // SAFETY: constants of the framework, here and below.
        let (class, internet, server, attributes, comment) = unsafe { (kSecClass, kSecClassInternetPassword, kSecAttrServer, kSecReturnAttributes, kSecAttrComment) };
        // Never together with the secret, which would ask.
        let Some(found) = search(&[(class, internet), (server, &name), (attributes, yes())], false)? else { return Ok(None) };
        Ok(Some(found.downcast_ref::<CFDictionary>().and_then(|a| text(a, comment)).unwrap_or_default()))
    }

    fn read(&self, name: &str, ask: bool) -> Result<Option<Zeroizing<Vec<u8>>>, Failure> {
        let name = guarded(name)?;
        let (class, internet, server, data) = unsafe { (kSecClass, kSecClassInternetPassword, kSecAttrServer, kSecReturnData) };
        let Some(found) = search(&[(class, internet), (server, &name), (data, yes())], ask)? else { return Ok(None) };
        let found = Wiped(found.downcast::<CFData>().map_err(|_| Failure::Other("the entry holds no data".into()))?);
        Ok(Some(Zeroizing::new(found.0.to_vec())))
    }

    fn add(&self, name: &str, note: &str, secret: &[u8]) -> Result<bool, Failure> {
        let (name, user, note, secret) = (guarded(name)?, CFString::from_str(APP_NAME), CFString::from_str(note), Wiped(CFData::from_bytes(secret)));
        let (class, internet, server, account, comment, data) = unsafe { (kSecClass, kSecClassInternetPassword, kSecAttrServer, kSecAttrAccount, kSecAttrComment, kSecValueData) };
        let entry = dictionary(&[(class, internet), (server, &name), (account, &user), (comment, &note), (data, &secret.0)]);
        // SAFETY: as in `search`; the new entry is not asked for.
        match with_questions(false, || unsafe { SecItemAdd(entry.as_opaque(), ptr::null_mut()) }) {
            s if s == errSecSuccess => Ok(true),
            s if s == errSecDuplicateItem => Ok(false),
            s => Err(failure(s, false)),
        }
    }

    /// An app may remove only what an app at the same place made, and the second entry was made at the place where the
    /// update waited. The system's own tool may; it is given the name and no secret, and no shell reads it.
    fn remove(&self, name: &str) -> Result<(), Failure> {
        let server_name = guarded(name)?;
        let (class, internet, server) = unsafe { (kSecClass, kSecClassInternetPassword, kSecAttrServer) };
        let query = dictionary(&[(class, internet), (server, &server_name)]);
        // SAFETY: as in `search`.
        let status = with_questions(false, || unsafe { SecItemDelete(query.as_opaque()) });
        if status == errSecSuccess || status == errSecItemNotFound {
            return Ok(());
        }
        let tool = Command::new("/usr/bin/security").args(["delete-internet-password", "-s", name]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        match tool {
            Ok(ended) if ended.success() => Ok(()),
            _ => Err(failure(status, false)),
        }
    }

    fn names(&self, start: &str) -> Result<Vec<String>, Failure> {
        let (class, internet, attributes, limit, all, server) = unsafe { (kSecClass, kSecClassInternetPassword, kSecReturnAttributes, kSecMatchLimit, kSecMatchLimitAll, kSecAttrServer) };
        let Some(found) = search(&[(class, internet), (attributes, yes()), (limit, all)], false)? else { return Ok(Vec::new()) };
        let found = found.downcast::<CFArray>().map_err(|_| Failure::Other("the Keychain gave no list".into()))?;
        // SAFETY: a list of CF objects; each is checked below.
        let found = unsafe { CFRetained::cast_unchecked::<CFArray<CFType>>(found) };
        let names = found.iter().filter_map(|entry| text(entry.downcast_ref::<CFDictionary>()?, server));
        Ok(names.filter(|name| name.starts_with(start) && is_ours(name)).collect())
    }
}

/// What macOS goes by when it decides whether to ask: the `cdhash` of the running program, in hexadecimal digits. Empty
/// for a program that is not signed at all.
pub fn this_build() -> &'static str {
    static BUILD: OnceLock<String> = OnceLock::new();
    BUILD.get_or_init(|| own_hash().unwrap_or_default())
}

fn own_hash() -> Option<String> {
    let mut about = ptr::null::<CFDictionary>();
    let none = SecCSFlags::empty();
    let file = own_code()?;
    // SAFETY: as in `own_code`.
    let about = unsafe {
        SecCode::copy_signing_information(&file, none, NonNull::from(&mut about));
        CFRetained::from_raw(NonNull::new(about.cast_mut())?)
    };
    // SAFETY: a dictionary of CF objects with texts as keys; the value is checked.
    let hash = unsafe { about.cast_unchecked::<CFString, CFType>().get(kSecCodeInfoUnique) }?.downcast::<CFData>().ok()?;
    Some(hash.to_vec().iter().map(|b| format!("{b:02x}")).collect())
}

fn own_code() -> Option<CFRetained<SecStaticCode>> {
    let (mut code, mut file) = (ptr::null_mut::<SecCode>(), ptr::null::<SecStaticCode>());
    let none = SecCSFlags::empty();
    // SAFETY: each call puts an object of ours (Create rule) where it is told to, or fails and leaves the null.
    unsafe {
        SecCode::copy_self(none, NonNull::from(&mut code));
        let code = CFRetained::from_raw(NonNull::new(code)?);
        code.copy_static_code(none, NonNull::from(&mut file));
        Some(CFRetained::from_raw(NonNull::new(file.cast_mut())?))
    }
}

/// What a program has to be signed with to count as another version of this one.
pub fn own_requirement() -> Option<CFRetained<SecRequirement>> {
    let mut ours = ptr::null_mut::<SecRequirement>();
    // SAFETY: as in `own_code`.
    unsafe {
        let code = own_code()?;
        SecCode::copy_designated_requirement(&code, SecCSFlags::empty(), NonNull::from(&mut ours));
        Some(CFRetained::from_raw(NonNull::new(ours)?))
    }
}

/// Whether the program that runs as this process, not the file it came from, is whole and fits the requirement. Only
/// for a child of ours that was not waited for: its number belongs to nobody else.
pub fn runs_as(process: u32, requirement: &SecRequirement) -> bool {
    let Ok(process) = i32::try_from(process) else { return false };
    let process = CFNumber::new_i32(process);
    let mut code = ptr::null_mut::<SecCode>();
    // SAFETY: a constant of the framework, a dictionary as it wants it, and as in `own_code`.
    unsafe {
        let who = dictionary(&[(kSecGuestAttributePid, &process)]);
        SecCode::copy_guest_with_attributes(None, Some(who.as_opaque()), SecCSFlags::empty(), NonNull::from(&mut code));
        let Some(code) = NonNull::new(code) else { return false };
        CFRetained::from_raw(code).check_validity(SecCSFlags::empty(), Some(requirement)) == errSecSuccess
    }
}
