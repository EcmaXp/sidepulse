use objc2_core_foundation::CFString;
use objc2_io_kit::{
    IOPMAssertionCreateWithName, IOPMAssertionID, IOPMAssertionRelease, kIOPMAssertionLevelOn,
};

use crate::awake::AwakeAssertion;

const NAME: &str = "SidePulse keeps this Mac awake for agents";
const KINDS: [&str; 3] = [
    "PreventUserIdleSystemSleep",
    "PreventDiskIdle",
    "PreventSystemSleep",
];

#[derive(Default)]
pub struct PowerAssertions {
    held: Vec<IOPMAssertionID>,
}

fn create(kind: &str) -> Result<IOPMAssertionID, String> {
    let mut id = 0;
    let error = unsafe {
        IOPMAssertionCreateWithName(
            Some(&CFString::from_str(kind)),
            kIOPMAssertionLevelOn,
            Some(&CFString::from_str(NAME)),
            &raw mut id,
        )
    };
    if error == 0 {
        Ok(id)
    } else {
        Err(format!("IOKit refused {kind}: {error:#x}"))
    }
}

impl AwakeAssertion for PowerAssertions {
    fn hold(&mut self) -> Result<(), String> {
        self.release();
        for kind in KINDS {
            match create(kind) {
                Ok(id) => self.held.push(id),
                Err(error) => {
                    self.release();
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    fn release(&mut self) {
        for id in self.held.drain(..) {
            IOPMAssertionRelease(id);
        }
    }

    fn is_held(&mut self) -> bool {
        !self.held.is_empty()
    }
}

impl Drop for PowerAssertions {
    fn drop(&mut self) {
        self.release();
    }
}
