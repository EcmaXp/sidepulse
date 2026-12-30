use std::ffi::{CStr, CString, c_char};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

use objc2_core_foundation::{
    CFBoolean, CFMutableDictionary, CFPropertyListCreateData, CFPropertyListFormat, CFRetained,
    CFString,
};
use objc2_io_kit::{
    IOBSDNameMatching, IOObjectConformsTo, IOObjectRelease, IORegistryEntryCreateCFProperties,
    IORegistryEntryCreateCFProperty, IORegistryEntryFromPath, IORegistryEntryGetParentEntry,
    IOServiceGetMatchingService, IOServiceMatching, io_object_t, kIOMainPortDefault,
};
use plist::{Dictionary, Value};
use sidepulse_device::usb::{DotAddress, PRODUCT_ID, VENDOR_ID};

const SERVICE_PLANE: &CStr = c"IOService";

pub struct Entry(pub io_object_t);

impl Drop for Entry {
    fn drop(&mut self) {
        IOObjectRelease(self.0);
    }
}

fn fixed_text<const SIZE: usize>(text: &CStr) -> [c_char; SIZE] {
    let mut fixed = [0; SIZE];
    for (slot, byte) in fixed[..SIZE - 1].iter_mut().zip(text.to_bytes()) {
        *slot = byte.cast_signed();
    }
    fixed
}

fn found(entry: io_object_t) -> Option<Entry> {
    (entry != 0).then_some(Entry(entry))
}

pub fn service(name: &CStr) -> Option<Entry> {
    unsafe {
        let matching = IOServiceMatching(name.as_ptr())?;
        found(IOServiceGetMatchingService(
            kIOMainPortDefault,
            Some(CFRetained::cast_unchecked(matching)),
        ))
    }
}

pub fn flag(service_name: &CStr, key: &str) -> Result<Option<bool>, String> {
    let entry = service(service_name).ok_or_else(|| format!("IOKit has no {service_name:?}"))?;
    let value = unsafe {
        IORegistryEntryCreateCFProperty(entry.0, Some(&CFString::from_str(key)), None, 0)
    };
    match value {
        None => Ok(None),
        Some(value) => match value.downcast_ref::<CFBoolean>() {
            Some(value) => Ok(Some(value.as_bool())),
            None => Err(format!("{service_name:?} {key} is no boolean")),
        },
    }
}

pub fn properties(entry: &Entry) -> Result<Dictionary, String> {
    let mut properties: *mut CFMutableDictionary = ptr::null_mut();
    let error = unsafe { IORegistryEntryCreateCFProperties(entry.0, &raw mut properties, None, 0) };
    let properties = ptr::NonNull::new(properties)
        .filter(|_| error == 0)
        .ok_or_else(|| format!("IOKit returned no properties: {error:#x}"))?;
    let data = unsafe {
        let properties = CFRetained::from_raw(properties);
        CFPropertyListCreateData(
            None,
            Some(&properties),
            CFPropertyListFormat::BinaryFormat_v1_0,
            0,
            ptr::null_mut(),
        )
    };
    let data = data.ok_or("the properties are no property list")?;
    Value::from_reader(std::io::Cursor::new(data.to_vec()))
        .map_err(|error| error.to_string())?
        .into_dictionary()
        .ok_or_else(|| "the properties are no dictionary".into())
}

pub fn product() -> Option<Dictionary> {
    let mut path = fixed_text::<512>(c"IODeviceTree:/product");
    let entry = found(unsafe { IORegistryEntryFromPath(kIOMainPortDefault, &raw mut path) })?;
    properties(&entry).ok()
}

fn parent(entry: &Entry) -> Option<Entry> {
    let mut plane = fixed_text::<128>(SERVICE_PLANE);
    let mut parent = 0;
    let error = unsafe { IORegistryEntryGetParentEntry(entry.0, &raw mut plane, &raw mut parent) };
    found(parent).filter(|_| error == 0)
}

fn is_usb_device(entry: &Entry) -> bool {
    let mut class = fixed_text::<128>(c"IOUSBHostDevice");
    unsafe { IOObjectConformsTo(entry.0, &raw mut class) }
}

fn disk_name(volume: &Path) -> Option<CString> {
    let path = CString::new(volume.as_os_str().as_bytes()).ok()?;
    let mut mount: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(path.as_ptr(), &raw mut mount) } != 0 {
        return None;
    }
    let text = |field: &[c_char]| -> Vec<u8> {
        field
            .iter()
            .map(|byte| byte.cast_unsigned())
            .take_while(|byte| *byte != 0)
            .collect()
    };
    if text(&mount.f_mntonname) != path.as_bytes() {
        return None;
    }
    let device = text(&mount.f_mntfromname);
    CString::new(device.strip_prefix(b"/dev/")?).ok()
}

pub fn dot_of_volume(volume: &Path) -> Option<DotAddress> {
    let volume = volume.canonicalize().ok()?;
    let disk = disk_name(&volume)?;
    let mut entry = found(unsafe {
        IOServiceGetMatchingService(
            kIOMainPortDefault,
            IOBSDNameMatching(kIOMainPortDefault, 0, disk.as_ptr())
                .map(|matching| CFRetained::cast_unchecked(matching)),
        )
    })?;
    while !is_usb_device(&entry) {
        entry = parent(&entry)?;
    }
    let properties = properties(&entry).ok()?;
    let number = |key: &str| properties.get(key)?.as_unsigned_integer();
    let is_dot = number("idVendor") == Some(VENDOR_ID.into())
        && number("idProduct") == Some(PRODUCT_ID.into());
    if !is_dot {
        return None;
    }
    Some(DotAddress::at_location(
        number("locationID")?.try_into().ok()?,
        number("USB Address")?.try_into().ok()?,
    ))
}
