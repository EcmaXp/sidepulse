use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSApplication};
use objc2_foundation::NSString;

const STOP_WARNING: &str = "Keeping the service running lets SidePulse continue monitoring \
    sessions and updating devices. A service that ends allows sleep (disablesleep 0), \
    so this Mac may sleep with its lid closed.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leave {
    MenuBarOnly,
    WithService,
    Stay,
}

fn alert(message: &str, details: &str, marker: MainThreadMarker) -> Retained<NSAlert> {
    let alert = NSAlert::new(marker);
    alert.setMessageText(&NSString::from_str(message));
    alert.setInformativeText(&NSString::from_str(details));
    alert
}

fn come_to_front(marker: MainThreadMarker) {
    NSApplication::sharedApplication(marker).activate();
}

pub fn question(marker: MainThreadMarker) -> Retained<NSAlert> {
    let title = "Also stop the SidePulse background service?";
    let alert = alert(title, STOP_WARNING, marker);
    alert.addButtonWithTitle(&NSString::from_str("Quit Status Bar Only"));
    alert.addButtonWithTitle(&NSString::from_str("Stop Service and Quit"));
    alert
        .addButtonWithTitle(&NSString::from_str("Cancel"))
        .setKeyEquivalent(&NSString::from_str("\x1b"));
    alert
}

pub fn ask_how_to_leave(marker: MainThreadMarker) -> Leave {
    let alert = question(marker);
    come_to_front(marker);
    let answer = alert.runModal();
    if answer == NSAlertFirstButtonReturn {
        Leave::MenuBarOnly
    } else if answer == NSAlertSecondButtonReturn {
        Leave::WithService
    } else {
        Leave::Stay
    }
}

pub fn say_that_the_service_still_runs(error: &str, marker: MainThreadMarker) {
    let alert = alert(
        "Couldn't stop the SidePulse background service",
        error,
        marker,
    );
    come_to_front(marker);
    alert.runModal();
}
