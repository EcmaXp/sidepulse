use std::ffi::{CStr, c_char, c_void};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::Duration;

use objc2_core_foundation::{CFArray, CFRetained, CFRunLoop, CFRunLoopMode, kCFRunLoopDefaultMode};
use objc2_disk_arbitration::{
    DADisk, DARegisterDiskAppearedCallback, DARegisterDiskDescriptionChangedCallback,
    DARegisterDiskDisappearedCallback, DASession,
};
use objc2_io_kit::{
    IOIteratorNext, IONotificationPort, IONotificationPortRef, IOObjectRelease,
    IOServiceAddMatchingNotification, IOServiceMatching, io_iterator_t, kIOFirstMatchNotification,
    kIOMainPortDefault, kIOTerminatedNotification,
};

const START_LIMIT: Duration = Duration::from_secs(5);

static IS_CHANGED: AtomicBool = AtomicBool::new(true);

pub fn take_change() -> bool {
    IS_CHANGED.swap(false, Ordering::AcqRel)
}

fn note_change() {
    IS_CHANGED.store(true, Ordering::Release);
}

unsafe extern "C-unwind" fn usb_changed(_context: *mut c_void, iterator: io_iterator_t) {
    loop {
        let device = IOIteratorNext(iterator);
        if device == 0 {
            break;
        }
        IOObjectRelease(device);
        note_change();
    }
}

unsafe extern "C-unwind" fn disk_changed(_disk: NonNull<DADisk>, _context: *mut c_void) {
    note_change();
}

unsafe extern "C-unwind" fn disk_described(
    _disk: NonNull<DADisk>,
    _keys: NonNull<CFArray>,
    _context: *mut c_void,
) {
    note_change();
}

fn watch_usb(run_loop: &CFRunLoop, mode: &CFRunLoopMode) -> Result<(), String> {
    let port: IONotificationPortRef = IONotificationPort::create(unsafe { kIOMainPortDefault });
    if port.is_null() {
        return Err("cannot watch USB".into());
    }
    let source = unsafe { IONotificationPort::run_loop_source(port) };
    let source = source.ok_or("cannot watch USB")?;
    run_loop.add_source(Some(&source), Some(mode));
    for event in [kIOFirstMatchNotification, kIOTerminatedNotification] {
        let mut name = notification_name(event);
        let mut iterator = 0;
        let error = unsafe {
            let matching = IOServiceMatching(c"IOUSBHostDevice".as_ptr());
            IOServiceAddMatchingNotification(
                port,
                &raw mut name,
                matching.map(|matching| CFRetained::cast_unchecked(matching)),
                Some(usb_changed),
                ptr::null_mut(),
                &raw mut iterator,
            )
        };
        if error != 0 {
            return Err(format!("cannot watch USB: {error:#x}"));
        }
        unsafe { usb_changed(ptr::null_mut(), iterator) };
    }
    Ok(())
}

fn notification_name(name: &CStr) -> [c_char; 128] {
    let mut fixed = [0; 128];
    for (slot, byte) in fixed[..127].iter_mut().zip(name.to_bytes()) {
        *slot = byte.cast_signed();
    }
    fixed
}

fn watch_disks(
    run_loop: &CFRunLoop,
    mode: &CFRunLoopMode,
) -> Result<CFRetained<DASession>, String> {
    unsafe {
        let session = DASession::new(None).ok_or("cannot watch disks")?;
        DARegisterDiskAppearedCallback(&session, None, Some(disk_changed), ptr::null_mut());
        DARegisterDiskDisappearedCallback(&session, None, Some(disk_changed), ptr::null_mut());
        DARegisterDiskDescriptionChangedCallback(
            &session,
            None,
            None,
            Some(disk_described),
            ptr::null_mut(),
        );
        session.schedule_with_run_loop(run_loop, mode);
        Ok(session)
    }
}

fn run(started: &Sender<Result<(), String>>) {
    let watched = (|| {
        let run_loop = CFRunLoop::current().ok_or("no run loop")?;
        let mode = unsafe { kCFRunLoopDefaultMode }.ok_or("no run loop mode")?;
        watch_usb(&run_loop, mode)?;
        watch_disks(&run_loop, mode)
    })();
    match watched {
        Ok(_session) => {
            let _ = started.send(Ok(()));
            CFRunLoop::run();
        }
        Err(error) => {
            let _ = started.send(Err(error));
        }
    }
}

pub fn watch() -> Result<(), String> {
    let (started, is_started) = channel();
    thread::Builder::new()
        .name("sidepulse-devices".into())
        .spawn(move || run(&started))
        .map_err(|error| error.to_string())?;
    is_started
        .recv_timeout(START_LIMIT)
        .map_err(|error| error.to_string())?
}
