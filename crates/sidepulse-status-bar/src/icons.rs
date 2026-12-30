use std::cell::RefCell;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::path::Path;

use block2::RcBlock;
use objc2::Message;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2_app_kit::{
    NSAffineTransformNSAppKitAdditions, NSBezierPath, NSColor, NSCompositingOperation, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSGraphicsContext, NSImage,
    NSRectFillUsingOperation, NSStringDrawing, NSWorkspace,
};
use objc2_core_graphics::CGContext;
use objc2_foundation::{NSAffineTransform, NSDictionary, NSPoint, NSRect, NSSize, NSString};
use sidepulse::menu::{MenuState, Motion, is_t3_origin, normalized_origin};
use sidepulse_core::AgentStatus;

pub const FRAMES: u32 = 48;
pub const SIDE: f64 = 18.0;
const GLYPH: f64 = 15.5;
const MOVING_GLYPH: f64 = 15.0;
const HOSTS: [(&[&str], &[&str], &str); 3] = [
    (
        &["vs code", "vscode", "visual studio code"],
        &[
            "/Applications/Visual Studio Code.app",
            "/Applications/Visual Studio Code - Insiders.app",
        ],
        "chevron.left.forwardslash.chevron.right",
    ),
    (&["cursor"], &["/Applications/Cursor.app"], "cursorarrow"),
    (&["windsurf"], &["/Applications/Windsurf.app"], "wind"),
];
const TERMINALS: [&str; 3] = [
    "/System/Applications/Utilities/Terminal.app",
    "/Applications/iTerm.app",
    "/Applications/iTerm2.app",
];
const BADGES: [(&str, &str, [f64; 3]); 6] = [
    ("codex", "CX", [0.12, 0.38, 0.32]),
    ("claude", "CL", [0.65, 0.31, 0.21]),
    ("grok", "G", [0.05, 0.055, 0.065]),
    ("cursor", "CU", [0.23, 0.27, 0.34]),
    ("junie", "J", [0.36, 0.24, 0.70]),
    ("opencode", "OC", [0.18, 0.36, 0.58]),
];
const OTHER_BADGE: [f64; 3] = [0.32, 0.36, 0.43];

type Image = Retained<NSImage>;

#[derive(PartialEq, Eq, Hash)]
struct RowKey {
    state: MenuState,
    provider: String,
    origin: String,
    place: u32,
}

thread_local! {
    static ORIGINS: RefCell<HashMap<(String, String), Option<Image>>> = RefCell::default();
    static ROWS: RefCell<HashMap<RowKey, Option<Image>>> =
        RefCell::default();
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

fn drawn(width: f64, draw: impl Fn() + 'static) -> Image {
    let handler = RcBlock::new(move |_: NSRect| {
        draw();
        Bool::YES
    });
    NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(width, SIDE), false, &handler)
}

fn draw(image: &NSImage, place: NSRect, opacity: f64) {
    image.drawInRect_fromRect_operation_fraction(
        place,
        rect(0.0, 0.0, 0.0, 0.0),
        NSCompositingOperation::SourceOver,
        opacity,
    );
}

pub fn symbol(name: &str, description: &str) -> Option<Image> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        Some(&NSString::from_str(description)),
    )?;
    image.setTemplate(true);
    Some(image)
}

pub fn state_symbol(state: MenuState) -> Option<Image> {
    symbol(state.symbol(), state.label())
}

fn tinted(place: NSRect, color: &NSColor, paint: impl FnOnce()) {
    let Some(context) = NSGraphicsContext::currentContext() else {
        return;
    };
    let context = context.CGContext();
    unsafe { CGContext::begin_transparency_layer(Some(&context), None) };
    paint();
    color.set();
    NSRectFillUsingOperation(place, NSCompositingOperation::SourceIn);
    CGContext::end_transparency_layer(Some(&context));
}

pub fn bar_glyph(state: MenuState) -> Option<Image> {
    let glyph = state_symbol(state)?;
    let edge = (SIDE - MOVING_GLYPH) / 2.0;
    Some(drawn(SIDE, move || {
        tinted(rect(0.0, 0.0, SIDE, SIDE), &NSColor::labelColor(), || {
            draw(&glyph, rect(edge, edge, MOVING_GLYPH, MOVING_GLYPH), 1.0);
        });
    }))
}

fn pulse(phase: f64) -> f64 {
    f64::midpoint(1.0, (2.0 * PI * phase).cos())
}

pub fn pulse_scale(phase: f64) -> f64 {
    0.82 + 0.18 * pulse(phase)
}

pub fn pulse_opacity(phase: f64) -> f64 {
    0.45 + 0.55 * pulse(phase)
}

fn draw_moving(image: &NSImage, motion: Motion, frame: u32) {
    let phase = f64::from(frame % FRAMES) / f64::from(FRAMES);
    let (scale, opacity) = match motion {
        Motion::Spin => (1.0, 1.0),
        Motion::Pulse => (pulse_scale(phase), pulse_opacity(phase)),
    };
    NSGraphicsContext::saveGraphicsState_class();
    let transform = NSAffineTransform::transform();
    transform.translateXBy_yBy(GLYPH / 2.0, SIDE / 2.0);
    if motion == Motion::Spin {
        transform.rotateByDegrees(-360.0 * phase);
    }
    transform.scaleBy(scale);
    transform.concat();
    let side = MOVING_GLYPH * GLYPH / SIDE;
    draw(image, rect(-side / 2.0, -side / 2.0, side, side), opacity);
    NSGraphicsContext::restoreGraphicsState_class();
}

fn app_icon(path: &str) -> Option<Image> {
    if !Path::new(path).exists() {
        return None;
    }
    let image = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(path));
    image.setSize(NSSize::new(SIDE, SIDE));
    Some(image)
}

fn named_app_icon(name: &str) -> Option<Image> {
    #[expect(deprecated)]
    let path = NSWorkspace::sharedWorkspace().fullPathForApplication(&NSString::from_str(name))?;
    app_icon(&path.to_string())
}

fn badge(provider: &str) -> Image {
    let known = BADGES.iter().find(|(name, ..)| *name == provider);
    let (label, [red, green, blue]) = known.map_or_else(
        || {
            let letters = provider.chars().filter(|letter| letter.is_alphanumeric());
            let label = letters.take(2).collect::<String>().to_uppercase();
            let is_empty = label.is_empty();
            (if is_empty { "A".into() } else { label }, OTHER_BADGE)
        },
        |(_, label, color)| ((*label).to_owned(), *color),
    );
    drawn(SIDE, move || {
        NSColor::colorWithCalibratedRed_green_blue_alpha(red, green, blue, 1.0).set();
        let shape = rect(1.0, 1.0, 16.0, 16.0);
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(shape, 4.0, 4.0).fill();
        let size = if label.chars().count() == 1 {
            12.0
        } else {
            8.5
        };
        let font: Retained<AnyObject> = NSFont::boldSystemFontOfSize(size).into();
        let color: Retained<AnyObject> = NSColor::whiteColor().into();
        let names = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
        let attributes = NSDictionary::from_slices(&names, &[&*font, &*color]);
        let text = NSString::from_str(&label);
        let size = unsafe { text.sizeWithAttributes(Some(&attributes)) };
        let (x, y) = ((SIDE - size.width) / 2.0, (SIDE - size.height) / 2.0);
        let place = rect(x, y, size.width, size.height);
        unsafe { text.drawInRect_withAttributes(place, Some(&attributes)) };
    })
}

fn provider_icon(provider: &str) -> Image {
    let icon = match provider {
        "codex" => {
            app_icon("/Applications/Codex.app").or_else(|| app_icon("/Applications/ChatGPT.app"))
        }
        "claude" => app_icon("/Applications/Claude.app"),
        "grok" => app_icon("/Applications/Grok.app"),
        _ => named_app_icon(provider),
    };
    icon.unwrap_or_else(|| badge(provider))
}

fn host_icon(origin: &str) -> Option<Image> {
    if origin.is_empty() {
        return None;
    }
    if is_t3_origin(Some(origin)) {
        return named_app_icon("T3 Code").or_else(|| symbol("macwindow", "T3 Code"));
    }
    let has = |words: &[&str]| words.iter().any(|word| origin.contains(word));
    let first_app = |paths: &[&str]| paths.iter().find_map(|path| app_icon(path));
    if let Some((_, paths, name)) = HOSTS.iter().find(|(words, ..)| has(words)) {
        return first_app(paths).or_else(|| symbol(name, origin));
    }
    if has(&["cli", "terminal", "command line"]) {
        return first_app(&TERMINALS).or_else(|| symbol("terminal", "Terminal"));
    }
    has(&["transcript"])
        .then(|| symbol("doc.text", "Transcript"))
        .flatten()
}

fn origin_icon(provider: &str, origin: &str) -> Option<Image> {
    let key = (provider.to_owned(), origin.to_owned());
    if let Some(known) = ORIGINS.with_borrow(|known| known.get(&key).cloned()) {
        return known;
    }
    let provider = provider_icon(provider);
    let icon = match host_icon(origin) {
        Some(host) => drawn(24.0, move || {
            draw(&host, rect(0.0, 1.0, GLYPH, GLYPH), 1.0);
            draw(&provider, rect(8.0, 1.0, GLYPH, GLYPH), 1.0);
        }),
        None => provider,
    };
    ORIGINS.with_borrow_mut(|known| known.insert(key, Some(icon.retain())));
    Some(icon)
}

fn row_icon(state: MenuState, origin: &NSImage, frame: Option<u32>) -> Option<Image> {
    let glyph = state_symbol(state)?;
    let origin = origin.retain();
    let width = origin.size().width;
    let motion = state.motion().zip(frame);
    Some(drawn(GLYPH + 3.0 + width, move || {
        tinted(
            rect(0.0, 0.0, GLYPH, SIDE),
            &NSColor::textColor(),
            || match motion {
                Some((motion, frame)) => draw_moving(&glyph, motion, frame),
                None => draw(&glyph, rect(0.0, 1.25, GLYPH, GLYPH), 1.0),
            },
        );
        draw(&origin, rect(GLYPH + 3.0, 0.0, width, SIDE), 1.0);
    }))
}

pub fn session_icon(status: &AgentStatus, frame: Option<u32>) -> Option<Image> {
    let state = MenuState::of(status.mode);
    let frame = frame.filter(|_| state.motion().is_some());
    let provider = status.provider.to_lowercase();
    let origin = normalized_origin(status.origin.as_deref());
    let place = frame.map_or(FRAMES, |frame| frame % FRAMES);
    let key = RowKey {
        state,
        provider: provider.clone(),
        origin: origin.clone(),
        place,
    };
    if let Some(known) = ROWS.with_borrow(|known| known.get(&key).cloned()) {
        return known;
    }
    let icon = origin_icon(&provider, &origin).and_then(|icon| row_icon(state, &icon, frame));
    ROWS.with_borrow_mut(|known| known.insert(key, icon.clone()));
    icon
}
