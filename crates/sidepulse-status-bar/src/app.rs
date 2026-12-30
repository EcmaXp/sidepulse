use std::cell::{Cell, OnceCell, RefCell};
use std::process;
use std::sync::mpsc::Receiver;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Instant, SystemTime};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSApplicationActivationPolicy, NSEventTrackingRunLoopMode,
    NSMenu, NSMenuDelegate, NSMenuItem, NSSlider, NSSquareStatusItemLength, NSStatusBar,
    NSStatusItem, NSWorkspace, NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
};
use objc2_foundation::{
    NSNotification, NSObject, NSObjectProtocol, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer,
};
use sidepulse::events::{EventServer, UiCommand};
use sidepulse::menu::{Action, MenuSettings, MenuState};
use sidepulse::opening::clear_old_requests;

use crate::alerts::{Leave, ask_how_to_leave, say_that_the_service_still_runs};
use crate::glyph::Glyph;
use crate::icons::{FRAMES, session_icon};
use crate::items::{Filler, Row, chosen, with_brightness};
use crate::perform::Context;
use crate::watch::{View, Watcher, say};

const FRAMES_PER_SECOND: f64 = 30.0;

static EVENTS: Mutex<Option<EventServer>> = Mutex::new(None);

thread_local! {
    static CONTROLLER: OnceCell<Retained<Controller>> = const { OnceCell::new() };
}

pub struct ControllerIvars {
    context: Context,
    status_item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    glyph: Option<Glyph>,
    view: RefCell<Option<View>>,
    is_stale: Cell<bool>,
    is_open: Cell<bool>,
    is_stopping: Cell<bool>,
    actions: RefCell<Vec<Action>>,
    rows: RefCell<Vec<Row>>,
    timer: RefCell<Option<Retained<NSTimer>>>,
    started: Instant,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "SidePulseMenuController"]
    #[ivars = ControllerIvars]
    pub struct Controller;

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSMenuDelegate for Controller {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, _menu: &NSMenu) {
            self.refill();
        }

        #[unsafe(method(menuWillOpen:))]
        fn menu_will_open(&self, _menu: &NSMenu) {
            self.ivars().is_open.set(true);
            self.start_moving();
        }

        #[unsafe(method(menuDidClose:))]
        fn menu_did_close(&self, _menu: &NSMenu) {
            self.ivars().is_open.set(false);
            self.stop_moving();
            self.draw_rows(None);
        }
    }

    impl Controller {
        #[unsafe(method(performMenuAction:))]
        fn perform_menu_action(&self, sender: &NSMenuItem) {
            let action = chosen(&self.ivars().actions.borrow(), sender.tag()).cloned();
            match action {
                Some(Action::Quit) => self.quit(),
                Some(action) => self.ivars().context.perform(action),
                None => {}
            }
        }

        #[unsafe(method(changeBrightness:))]
        fn change_brightness(&self, sender: &NSSlider) {
            let actions = self.ivars().actions.borrow();
            let action = chosen(&actions, sender.tag())
                .and_then(|action| with_brightness(action, sender.doubleValue()));
            if let Some(action) = action {
                self.ivars().context.perform(action);
            }
        }

        #[unsafe(method(moveIcons:))]
        fn move_icons(&self, _timer: &NSTimer) {
            let frames = self.ivars().started.elapsed().as_secs_f64() * FRAMES_PER_SECOND;
            let frame = (frames % f64::from(FRAMES)) as u32;
            self.draw_rows(Some(frame));
        }

        #[unsafe(method(displayOptionsChanged:))]
        fn display_options_changed(&self, _notification: &NSNotification) {
            on_main(|controller| {
                controller.show_state();
                if controller.ivars().is_open.get() {
                    controller.stop_moving();
                    controller.draw_rows(None);
                    controller.start_moving();
                }
            });
        }
    }
);

fn may_move() -> bool {
    !NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

fn on_main(act: impl FnOnce(&Controller) + Send + 'static) {
    DispatchQueue::main().exec_async(move || {
        CONTROLLER.with(|controller| {
            if let Some(controller) = controller.get() {
                act(controller);
            }
        });
    });
}

fn outside_the_queue(act: impl Fn(&Controller) + Send + Clone + 'static) {
    on_main(move |_| {
        let block = RcBlock::new(move || {
            CONTROLLER.with(|controller| controller.get().map(|controller| act(controller)));
        });
        unsafe { NSRunLoop::mainRunLoop().performBlock(&block) };
    });
}

fn leave() -> ! {
    let mut events = EVENTS.lock().unwrap_or_else(PoisonError::into_inner);
    drop(events.take());
    process::exit(0)
}

impl Controller {
    fn new(context: Context, shows_icon: bool, marker: MainThreadMarker) -> Retained<Self> {
        let status_item =
            NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
        status_item.setVisible(shows_icon);
        let menu = NSMenu::new(marker);
        status_item.setMenu(Some(&menu));
        let glyph = status_item.button(marker).map(Glyph::new);
        let controller = Self::alloc(marker).set_ivars(ControllerIvars {
            context,
            status_item,
            menu,
            glyph,
            view: RefCell::default(),
            is_stale: Cell::new(true),
            is_open: Cell::new(false),
            is_stopping: Cell::new(false),
            actions: RefCell::default(),
            rows: RefCell::default(),
            timer: RefCell::default(),
            started: Instant::now(),
        });
        let controller: Retained<Self> = unsafe { msg_send![super(controller), init] };
        let delegate = ProtocolObject::from_ref(&*controller);
        controller.ivars().menu.setDelegate(Some(delegate));
        unsafe {
            NSWorkspace::sharedWorkspace()
                .notificationCenter()
                .addObserver_selector_name_object(
                    &controller,
                    sel!(displayOptionsChanged:),
                    Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
                    None,
                );
        }
        controller
    }

    fn show(&self, view: View) {
        self.ivars().view.replace(Some(view));
        self.ivars().is_stale.set(true);
        self.show_state();
    }

    fn show_state(&self) {
        let ivars = self.ivars();
        let (state, has_failed_output, shows_icon) = match &*ivars.view.borrow() {
            Some(view) => (view.state, view.has_failed_output, view.shows_icon),
            None => return,
        };
        if ivars.status_item.isVisible() != shows_icon {
            ivars.status_item.setVisible(shows_icon);
        }
        let Some(button) = ivars.status_item.button(self.mtm()) else {
            return;
        };
        let description = NSString::from_str(&state.description(has_failed_output));
        button.setToolTip(Some(&description));
        button.setAccessibilityLabel(Some(&description));
        if let Some(glyph) = &ivars.glyph {
            if shows_icon {
                glyph.show(state, may_move());
            } else {
                glyph.hide();
            }
        }
    }

    fn refill(&self) {
        let ivars = self.ivars();
        if ivars.is_open.get() || !ivars.is_stale.get() {
            return;
        }
        let Some(entries) = ivars
            .view
            .borrow()
            .as_ref()
            .map(|view| view.entries.clone())
        else {
            return;
        };
        let mut filler = Filler::new(self.as_ref(), self.mtm());
        ivars.menu.removeAllItems();
        filler.fill(&ivars.menu, entries);
        ivars.actions.replace(filler.actions);
        ivars.rows.replace(filler.rows);
        ivars.is_stale.set(false);
    }

    fn draw_rows(&self, frame: Option<u32>) {
        for row in self.ivars().rows.borrow().iter() {
            if MenuState::of(row.status.mode).motion().is_some() {
                let icon = session_icon(&row.status, frame);
                row.item.setImage(icon.as_deref());
            }
        }
    }

    fn start_moving(&self) {
        let ivars = self.ivars();
        let has_motion = |row: &Row| MenuState::of(row.status.mode).motion().is_some();
        let moves = ivars.rows.borrow().iter().any(has_motion) && may_move();
        if !moves || ivars.timer.borrow().is_some() {
            return;
        }
        let target: &AnyObject = self.as_ref();
        let timer = unsafe {
            NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(
                1.0 / FRAMES_PER_SECOND,
                target,
                sel!(moveIcons:),
                None,
                true,
            )
        };
        timer.setTolerance(0.005);
        let run_loop = NSRunLoop::mainRunLoop();
        unsafe {
            run_loop.addTimer_forMode(&timer, NSRunLoopCommonModes);
            run_loop.addTimer_forMode(&timer, NSEventTrackingRunLoopMode);
        }
        ivars.timer.replace(Some(timer));
    }

    fn stop_moving(&self) {
        if let Some(timer) = self.ivars().timer.take() {
            timer.invalidate();
        }
    }

    fn quit(&self) {
        if self.ivars().is_stopping.get() {
            return;
        }
        match ask_how_to_leave(self.mtm()) {
            Leave::Stay => {}
            Leave::MenuBarOnly => leave(),
            Leave::WithService => {
                self.ivars().is_stopping.set(true);
                let context = self.ivars().context.clone();
                thread::spawn(move || match context.stop_service() {
                    Ok(()) => leave(),
                    Err(error) => outside_the_queue(move |controller| {
                        controller.ivars().is_stopping.set(false);
                        say_that_the_service_still_runs(&error, controller.mtm());
                    }),
                });
            }
        }
    }

    fn open_menu(&self) {
        let ivars = self.ivars();
        if ivars.status_item.isVisible() {
            if let Some(button) = ivars.status_item.button(self.mtm()) {
                unsafe { button.performClick(None) };
            }
        } else {
            ivars.context.perform(Action::OpenSettings);
        }
    }
}

fn answer(command: UiCommand) {
    match command {
        UiCommand::OpenSettings => on_main(|controller| {
            controller.ivars().context.perform(Action::OpenSettings);
        }),
        UiCommand::OpenMenu => outside_the_queue(Controller::open_menu),
    }
}

pub fn run(context: Context, wake: Receiver<()>) -> Result<(), String> {
    let marker = MainThreadMarker::new().ok_or("the menu bar needs the main thread")?;
    say("launching status item");
    clear_old_requests(&context.files.resume_requests(), SystemTime::now());
    ctrlc::set_handler(|| leave()).map_err(|error| error.to_string())?;
    let app = NSApplication::sharedApplication(marker);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let document = context.settings.document().unwrap_or_default();
    let settings = MenuSettings::parse(&document, &context.settings.parsed(&document));
    let controller = Controller::new(context.clone(), settings.shows_icon, marker);
    let mut watcher = Watcher::new(context.files.clone(), context.settings.clone());
    let first = watcher.look();
    controller.show(first.clone());
    CONTROLLER.with(|place| place.set(controller).ok());
    say("status item created");
    for socket in context.files.event_sockets().iter().take(1) {
        match EventServer::start(socket, answer) {
            Ok(server) => {
                *EVENTS.lock().unwrap_or_else(PoisonError::into_inner) = Some(server);
            }
            Err(error) => say(&format!("event socket error: {error}")),
        }
    }
    thread::spawn(move || {
        watcher.run(Some(first), &wake, |view| {
            on_main(move |controller| controller.show(view))
        });
    });
    app.run();
    Ok(())
}
