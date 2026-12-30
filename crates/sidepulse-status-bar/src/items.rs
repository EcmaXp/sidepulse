use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSControlStateValueOff, NSControlStateValueOn, NSMenu, NSMenuItem, NSSlider, NSView,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use sidepulse::menu::{Action, Entry, Item, MenuDevice};
use sidepulse_core::AgentStatus;

use crate::icons::session_icon;

pub struct Row {
    pub item: Retained<NSMenuItem>,
    pub status: AgentStatus,
}

pub struct Filler<'a> {
    pub target: &'a AnyObject,
    pub marker: MainThreadMarker,
    pub actions: Vec<Action>,
    pub rows: Vec<Row>,
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

impl<'a> Filler<'a> {
    pub fn new(target: &'a AnyObject, marker: MainThreadMarker) -> Self {
        Self {
            target,
            marker,
            actions: Vec::new(),
            rows: Vec::new(),
        }
    }

    fn remember(&mut self, action: Action) -> isize {
        self.actions.push(action);
        isize::try_from(self.actions.len() - 1).unwrap_or(-1)
    }

    fn item(&mut self, entry: Item) -> Retained<NSMenuItem> {
        let item = NSMenuItem::new(self.marker);
        item.setTitle(&NSString::from_str(&entry.title));
        item.setKeyEquivalent(&NSString::from_str(entry.key));
        item.setState(if entry.is_on {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        let tooltip = entry.tooltip.as_deref().map(NSString::from_str);
        item.setToolTip(tooltip.as_deref());
        if let Some(action) = entry.action {
            if let Action::OpenSession(status) = &action {
                item.setImage(session_icon(status, None).as_deref());
                self.rows.push(Row {
                    item: item.clone(),
                    status: (**status).clone(),
                });
            }
            unsafe {
                item.setTarget(Some(self.target));
                item.setAction(Some(sel!(performMenuAction:)));
            }
            item.setTag(self.remember(action));
        }
        if !entry.children.is_empty() {
            let children = NSMenu::new(self.marker);
            self.fill(&children, entry.children);
            item.setSubmenu(Some(&children));
        }
        item
    }

    fn slider(&mut self, device: MenuDevice) -> Retained<NSMenuItem> {
        let slider =
            NSSlider::initWithFrame(NSSlider::alloc(self.marker), rect(14.0, 6.0, 202.0, 22.0));
        slider.setMinValue(0.0);
        slider.setMaxValue(255.0);
        slider.setDoubleValue(f64::from(device.brightness));
        slider.setContinuous(false);
        slider.setTag(self.remember(Action::SetBrightness(device)));
        unsafe {
            slider.setTarget(Some(self.target));
            slider.setAction(Some(sel!(changeBrightness:)));
        }
        let view = NSView::initWithFrame(NSView::alloc(self.marker), rect(0.0, 0.0, 230.0, 34.0));
        view.addSubview(&slider);
        let item = NSMenuItem::new(self.marker);
        item.setView(Some(&view));
        item
    }

    pub fn fill(&mut self, menu: &NSMenu, entries: Vec<Entry>) {
        for entry in entries {
            let item = match entry {
                Entry::Separator => NSMenuItem::separatorItem(self.marker),
                Entry::Item(item) => self.item(item),
                Entry::Slider(device) => self.slider(device),
            };
            menu.addItem(&item);
        }
    }
}

pub fn chosen(actions: &[Action], tag: isize) -> Option<&Action> {
    usize::try_from(tag).ok().and_then(|tag| actions.get(tag))
}

pub fn with_brightness(action: &Action, value: f64) -> Option<Action> {
    let Action::SetBrightness(device) = action else {
        return None;
    };
    let mut device = device.clone();
    device.brightness = value.round_ties_even().clamp(0.0, 255.0) as u8;
    Some(Action::SetBrightness(device))
}
