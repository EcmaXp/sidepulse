use std::cell::{Cell, OnceCell};
use std::f64::consts::PI;
use std::ptr;

use block2::StackBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAppearanceCustomization, NSAutoresizingMaskOptions, NSStatusBarButton, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSNumber, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{
    CAAnimation, CABasicAnimation, CAKeyframeAnimation, CALayer, CAMediaTiming,
    CAMediaTimingFunction, CATransaction, kCAAnimationLinear, kCAMediaTimingFunctionLinear,
};
use sidepulse::menu::{MenuState, Motion};

use crate::icons::{FRAMES, SIDE, bar_glyph, pulse_opacity, pulse_scale, state_symbol};

const PIXELS: f64 = 2.0 * SIDE;
const SECONDS: f64 = FRAMES as f64 / 30.0;

pub struct GlyphIvars {
    layer: Retained<CALayer>,
    state: Cell<MenuState>,
}

define_class!(
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[name = "SidePulseGlyphView"]
    #[ivars = GlyphIvars]
    pub struct GlyphView;

    impl GlyphView {
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> Option<Retained<NSView>> {
            None
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidChangeEffectiveAppearance] };
            self.paint();
        }
    }
);

fn without_animation(change: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    change();
    CATransaction::commit();
}

fn numbers(value: impl Fn(f64) -> f64) -> Retained<NSArray<NSNumber>> {
    let steps = 0..=FRAMES;
    let values: Vec<_> = steps
        .map(|step| NSNumber::new_f64(value(f64::from(step) / f64::from(FRAMES))))
        .collect();
    NSArray::from_retained_slice(&values)
}

fn repeat(layer: &CALayer, animation: &CAAnimation, key: &str) {
    animation.setDuration(SECONDS);
    animation.setRepeatCount(f32::INFINITY);
    layer.addAnimation_forKey(animation, Some(&NSString::from_str(key)));
}

fn spin(layer: &CALayer) {
    let key = "transform.rotation.z";
    let animation = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str(key)));
    unsafe {
        animation.setFromValue(Some(&NSNumber::new_f64(0.0)));
        animation.setToValue(Some(&NSNumber::new_f64(-2.0 * PI)));
        let linear = CAMediaTimingFunction::functionWithName(kCAMediaTimingFunctionLinear);
        animation.setTimingFunction(Some(&linear));
    }
    repeat(layer, &animation, key);
}

fn pulse(layer: &CALayer) {
    let opacity = numbers(pulse_opacity);
    let scale = numbers(pulse_scale);
    for (key, values) in [("opacity", opacity), ("transform.scale", scale)] {
        let path = NSString::from_str(key);
        let animation = CAKeyframeAnimation::animationWithKeyPath(Some(&path));
        unsafe {
            animation.setValues(Some(values.cast_unchecked::<AnyObject>()));
            animation.setCalculationMode(kCAAnimationLinear);
        }
        animation.setKeyTimes(Some(&numbers(|phase| phase)));
        repeat(layer, &animation, key);
    }
}

impl GlyphView {
    pub fn new(frame: NSRect, marker: MainThreadMarker) -> Retained<Self> {
        let layer = CALayer::layer();
        without_animation(|| {
            let side = CGSize::new(SIDE, SIDE);
            layer.setBounds(CGRect::new(CGPoint::new(0.0, 0.0), side));
            layer.setAnchorPoint(CGPoint::new(0.5, 0.5));
            layer.setPosition(CGPoint::new(SIDE / 2.0, SIDE / 2.0));
        });
        let view: Allocated<Self> = Self::alloc(marker);
        let view = view.set_ivars(GlyphIvars {
            layer,
            state: Cell::default(),
        });
        let view: Retained<Self> = unsafe { msg_send![super(view), initWithFrame: frame] };
        view.setWantsLayer(true);
        if let Some(backing) = view.layer() {
            backing.setMasksToBounds(true);
            backing.addSublayer(&view.ivars().layer);
        }
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin
                | NSAutoresizingMaskOptions::ViewMaxYMargin,
        );
        view
    }

    fn paint(&self) {
        let Some(image) = bar_glyph(self.ivars().state.get()) else {
            return;
        };
        let layer = &self.ivars().layer;
        let paint = StackBlock::new(|| {
            let mut place = NSRect::new(NSPoint::ZERO, NSSize::new(PIXELS, PIXELS));
            let bitmap = unsafe {
                image.CGImageForProposedRect_context_hints(ptr::from_mut(&mut place), None, None)
            };
            let contents = bitmap.as_deref().map(AsRef::<AnyObject>::as_ref);
            without_animation(|| unsafe { layer.setContents(contents) });
        });
        self.effectiveAppearance()
            .performAsCurrentDrawingAppearance(&paint);
    }

    pub fn has_picture(&self) -> bool {
        unsafe { self.ivars().layer.contents() }.is_some()
    }

    pub fn motions(&self) -> Vec<String> {
        let keys = self.ivars().layer.animationKeys();
        keys.map(|keys| keys.iter().map(|key| key.to_string()).collect())
            .unwrap_or_default()
    }

    pub fn play(&self, state: MenuState, motion: Motion) {
        self.ivars().state.set(state);
        self.paint();
        self.setHidden(false);
        let layer = &self.ivars().layer;
        layer.removeAllAnimations();
        match motion {
            Motion::Spin => spin(layer),
            Motion::Pulse => pulse(layer),
        }
    }

    pub fn rest(&self) {
        self.ivars().layer.removeAllAnimations();
        self.setHidden(true);
    }
}

pub struct Glyph {
    button: Retained<NSStatusBarButton>,
    view: OnceCell<Retained<GlyphView>>,
    shown: Cell<Option<(MenuState, bool)>>,
}

impl Glyph {
    pub fn new(button: Retained<NSStatusBarButton>) -> Self {
        Self {
            button,
            view: OnceCell::new(),
            shown: Cell::new(None),
        }
    }

    fn view(&self) -> &GlyphView {
        self.view.get_or_init(|| {
            let size = self.button.bounds().size;
            let corner = NSPoint::new((size.width - SIDE) / 2.0, (size.height - SIDE) / 2.0);
            let frame = NSRect::new(corner, NSSize::new(SIDE, SIDE));
            let view = GlyphView::new(frame, self.button.mtm());
            self.button.addSubview(&view);
            view
        })
    }

    pub fn show(&self, state: MenuState, may_move: bool) {
        if self.shown.replace(Some((state, may_move))) == Some((state, may_move)) {
            return;
        }
        if let Some(motion) = state.motion().filter(|_| may_move) {
            self.button.setImage(None);
            self.view().play(state, motion);
        } else {
            self.rest();
            self.button.setImage(state_symbol(state).as_deref());
        }
    }

    fn rest(&self) {
        if let Some(view) = self.view.get() {
            view.rest();
        }
    }

    pub fn hide(&self) {
        self.shown.set(None);
        self.rest();
    }
}
