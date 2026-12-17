//! A picture you can zoom into and move around: the lightbox's stage.
//!
//! The wheel (or a two-finger scroll) zooms about the cursor, a drag moves a
//! zoomed picture, and a click steps back: from zoomed to fitted, from fitted
//! to `on_click` (the lightbox closes). The zoom itself lives in the app
//! ([`Zoom`], handed back through `on_zoom`), so the header's buttons and the
//! keyboard change the same value; this widget only does the geometry, which
//! needs the stage's size and the picture's.
//!
//! The picture must be an `image` / `gif` with `Shrink` lengths and
//! `ContentFit::Contain`: laid out once inside the stage it reports its own
//! proportions, and laid out again at the exact zoomed size it fills it.

use iced::advanced::layout;
use iced::advanced::mouse;
use iced::advanced::renderer;
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Layout, Renderer as _, Shell, Widget};
use iced::{Element, Event, Length, Point, Rectangle, Size, Vector};

/// How far in a picture goes, as a multiple of its fitted size.
pub const MAX_ZOOM: f32 = 8.0;
/// One press of a zoom button or key: two presses double the size.
pub const ZOOM_STEP: f32 = std::f32::consts::SQRT_2;
/// One notch of a mouse wheel.
const WHEEL_NOTCH: f32 = 1.2;
/// A trackpad reports pixels: this many double the size.
const PIXELS_PER_DOUBLING: f32 = 160.0;
/// A press that moved less than this is a click, not a drag.
const CLICK_SLOP: f32 = 4.0;
/// Scales this close to 1 are "fitted".
const FIT_EPSILON: f32 = 0.005;

/// How a picture is shown: `scale` 1 fits it to the stage, and `x` / `y` move
/// its centre away from the stage's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Zoom {
    pub scale: f32,
    pub x: f32,
    pub y: f32,
}

impl Default for Zoom {
    fn default() -> Self {
        Self { scale: 1.0, x: 0.0, y: 0.0 }
    }
}

impl Zoom {
    /// Fitted to the stage: not zoomed in.
    pub fn is_fit(&self) -> bool {
        self.scale <= 1.0 + FIT_EPSILON
    }

    pub fn can_zoom_in(&self) -> bool {
        self.scale < MAX_ZOOM - FIT_EPSILON
    }

    /// Zoomed by `factor`, keeping the point `at` (measured from the stage's
    /// centre) on the same spot of the picture.
    pub fn about(self, factor: f32, at: Vector) -> Self {
        let scale = (self.scale * factor).clamp(1.0, MAX_ZOOM);
        if scale <= 1.0 + FIT_EPSILON {
            return Self::default();
        }
        let ratio = scale / self.scale.max(f32::MIN_POSITIVE);
        Self {
            scale,
            x: at.x - (at.x - self.x) * ratio,
            y: at.y - (at.y - self.y) * ratio,
        }
    }

    /// Zoomed by `factor` about the middle of the stage (buttons and keys).
    pub fn stepped(self, factor: f32) -> Self {
        self.about(factor, Vector::new(0.0, 0.0))
    }

    /// The same view with the picture kept on the stage: centred along an
    /// axis it doesn't fill, and never showing empty stage beyond an edge
    /// along one it overflows. `fitted` is the picture's size at scale 1.
    pub fn clamped(self, fitted: Size, stage: Size) -> Self {
        let scale = if self.scale.is_finite() { self.scale.clamp(1.0, MAX_ZOOM) } else { 1.0 };
        let reach = |picture: f32, stage: f32, offset: f32| {
            let spare = ((picture * scale - stage) / 2.0).max(0.0);
            if offset.is_finite() { offset.clamp(-spare, spare) } else { 0.0 }
        };
        Self {
            scale,
            x: reach(fitted.width, stage.width, self.x),
            y: reach(fitted.height, stage.height, self.y),
        }
    }

    /// For the header: "Fit", "1.5×", "8×".
    pub fn label(&self) -> String {
        if self.is_fit() {
            return "Fit".into();
        }
        let tenths = (self.scale * 10.0).round() / 10.0;
        if (tenths - tenths.round()).abs() < 0.05 {
            format!("{}\u{d7}", tenths.round() as u32)
        } else {
            format!("{tenths:.1}\u{d7}")
        }
    }
}

/// The factor a wheel or trackpad movement zooms by (up = in).
fn wheel_factor(delta: &mouse::ScrollDelta) -> f32 {
    match delta {
        mouse::ScrollDelta::Lines { y, .. } => WHEEL_NOTCH.powf(y.clamp(-10.0, 10.0)),
        mouse::ScrollDelta::Pixels { y, .. } => 2f32.powf(y.clamp(-400.0, 400.0) / PIXELS_PER_DOUBLING),
    }
}

/// `picture` scaled (up or down) to sit inside `stage`, proportions kept.
/// A picture whose size isn't known yet takes the stage.
fn fit(picture: Size, stage: Size) -> Size {
    if picture.width <= 0.0 || picture.height <= 0.0 {
        return stage;
    }
    let factor = (stage.width / picture.width).min(stage.height / picture.height);
    Size::new(picture.width * factor, picture.height * factor)
}

pub struct Zoomable<'a, Message> {
    content: Element<'a, Message>,
    zoom: Zoom,
    on_zoom: Box<dyn Fn(Zoom) -> Message + 'a>,
    on_click: Option<Message>,
}

impl<'a, Message> Zoomable<'a, Message> {
    /// `picture` shown at `zoom`; every change the pointer makes is sent
    /// through `on_zoom`.
    pub fn new(
        picture: impl Into<Element<'a, Message>>,
        zoom: Zoom,
        on_zoom: impl Fn(Zoom) -> Message + 'a,
    ) -> Self {
        Self { content: picture.into(), zoom, on_zoom: Box::new(on_zoom), on_click: None }
    }

    /// Sent for a click (not a drag) while the picture is fitted.
    pub fn on_click(mut self, message: Message) -> Self {
        self.on_click = Some(message);
        self
    }
}

#[derive(Default)]
struct State {
    press: Option<Press>,
}

/// A left press on the stage, until its release.
struct Press {
    at: Point,
    /// The view when it went down: a drag is measured from here, so a slow
    /// app can't make it drift.
    from: Zoom,
    dragged: bool,
}

/// The picture's size at scale 1 and the view actually drawn, read back from
/// what `layout` made of `zoom`.
fn shown(zoom: Zoom, stage: Size, picture: Size) -> (Size, Zoom) {
    let scale = if zoom.scale.is_finite() { zoom.scale.clamp(1.0, MAX_ZOOM) } else { 1.0 };
    let fitted = Size::new(picture.width / scale, picture.height / scale);
    (fitted, zoom.clamped(fitted, stage))
}

impl<'a, Message: Clone> Widget<Message, iced::Theme, iced::Renderer> for Zoomable<'a, Message> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let child = &mut tree.children[0];
        // Once inside the stage, for the picture's proportions...
        let natural = self.content.as_widget_mut()
            .layout(child, renderer, &layout::Limits::new(Size::ZERO, limits.max()))
            .size();
        // (A stage with no size of its own is as large as the picture.)
        let stage = limits.resolve(Length::Fill, Length::Fill, natural);
        let fitted = fit(natural, stage);
        let zoom = self.zoom.clamped(fitted, stage);
        let size = Size::new(fitted.width * zoom.scale, fitted.height * zoom.scale);
        // ...then at exactly the size it is shown at.
        let picture = self.content.as_widget_mut()
            .layout(child, renderer, &layout::Limits::new(size, size))
            .move_to(Point::new(
                (stage.width - size.width) / 2.0 + zoom.x,
                (stage.height - size.height) / 2.0 + zoom.y,
            ));
        layout::Node::with_children(stage, vec![picture])
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let Some(stage) = layout.bounds().intersection(viewport) else { return };
        let Some(picture) = layout.children().next() else { return };
        // A zoomed picture is larger than the stage: nothing of it is drawn
        // outside.
        renderer.with_layer(stage, |renderer| {
            self.content.as_widget().draw(&tree.children[0], renderer, theme, style, picture, cursor, &stage);
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let Some(picture) = layout.children().next() else { return };
        // An animation steps its frames on redraws.
        self.content.as_widget_mut().update(
            &mut tree.children[0], event, picture, cursor, renderer, clipboard, shell, viewport,
        );
        let Event::Mouse(event) = event else { return };
        let (fitted, now) = shown(self.zoom, bounds.size(), picture.bounds().size());
        let state = tree.state.downcast_mut::<State>();
        match event {
            mouse::Event::WheelScrolled { delta } => {
                let Some(at) = cursor.position_over(bounds) else { return };
                let next = now.about(wheel_factor(delta), at - bounds.center()).clamped(fitted, bounds.size());
                if next != self.zoom {
                    shell.publish((self.on_zoom)(next));
                }
                shell.capture_event();
            }
            mouse::Event::ButtonPressed(mouse::Button::Left) => {
                let Some(at) = cursor.position_over(bounds) else { return };
                state.press = Some(Press { at, from: now, dragged: false });
                shell.capture_event();
            }
            mouse::Event::CursorMoved { position } => {
                let Some(press) = &mut state.press else { return };
                let moved = *position - press.at;
                if !press.dragged && moved.x.hypot(moved.y) > CLICK_SLOP {
                    press.dragged = true;
                }
                if press.dragged && !press.from.is_fit() {
                    let next = Zoom { x: press.from.x + moved.x, y: press.from.y + moved.y, ..press.from }
                        .clamped(fitted, bounds.size());
                    if next != self.zoom {
                        shell.publish((self.on_zoom)(next));
                    }
                }
                shell.capture_event();
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                let Some(press) = state.press.take() else { return };
                if !press.dragged {
                    // A click steps back: zoomed → fitted → closed.
                    if !now.is_fit() {
                        shell.publish((self.on_zoom)(Zoom::default()));
                    } else if let Some(message) = &self.on_click {
                        shell.publish(message.clone());
                    }
                }
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        let zoomed = !self.zoom.is_fit();
        if zoomed && state.press.as_ref().is_some_and(|press| press.dragged) {
            mouse::Interaction::Grabbing
        } else if !cursor.is_over(layout.bounds()) {
            mouse::Interaction::default()
        } else if zoomed {
            mouse::Interaction::Grab
        } else {
            // Fitted: a click closes it, as it always did.
            mouse::Interaction::ZoomOut
        }
    }
}

impl<'a, Message: Clone + 'a> From<Zoomable<'a, Message>> for Element<'a, Message> {
    fn from(zoomable: Zoomable<'a, Message>) -> Self {
        Element::new(zoomable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAGE: Size = Size::new(800.0, 600.0);
    /// A wide picture fitted to the stage: full width, half its height.
    const WIDE: Size = Size::new(800.0, 300.0);

    #[test]
    fn a_picture_is_fitted_to_the_stage_whatever_its_size() {
        assert_eq!(fit(Size::new(1600.0, 600.0), STAGE), WIDE);
        assert_eq!(fit(Size::new(80.0, 30.0), STAGE), WIDE, "a small one is enlarged, as before");
        assert_eq!(fit(Size::new(300.0, 600.0), STAGE), Size::new(300.0, 600.0));
        assert_eq!(fit(Size::ZERO, STAGE), STAGE, "not measured yet");
    }

    #[test]
    fn zooming_keeps_the_point_under_the_cursor_where_it_is() {
        let at = Vector::new(200.0, -50.0);
        let before = Zoom { scale: 2.0, x: 40.0, y: 10.0 };
        let after = before.about(1.5, at);
        assert_eq!(after.scale, 3.0);
        // The picture point under the cursor, in fitted-picture units.
        let under = |z: Zoom| ((at.x - z.x) / z.scale, (at.y - z.y) / z.scale);
        let (a, b) = (under(before), under(after));
        assert!((a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3, "{a:?} / {b:?}");
    }

    #[test]
    fn zoom_stops_at_fitted_and_at_the_limit() {
        let z = Zoom { scale: 1.1, x: 30.0, y: 0.0 }.stepped(1.0 / ZOOM_STEP);
        assert_eq!(z, Zoom::default(), "back at fitted the picture is centred again");
        assert!(z.is_fit() && z.can_zoom_in());
        let mut z = Zoom::default();
        for _ in 0..40 {
            z = z.stepped(ZOOM_STEP);
        }
        assert_eq!(z.scale, MAX_ZOOM);
        assert!(!z.can_zoom_in());
        assert_eq!(Zoom::default().about(0.5, Vector::new(100.0, 100.0)), Zoom::default());
    }

    #[test]
    fn a_zoomed_picture_never_leaves_empty_stage_behind_an_edge() {
        // Twice the size: 1600 × 600, exactly the stage's height.
        let z = Zoom { scale: 2.0, x: 900.0, y: 80.0 }.clamped(WIDE, STAGE);
        assert_eq!((z.x, z.y), (400.0, 0.0), "to its left edge, and centred where it fits");
        let z = Zoom { scale: 2.0, x: -900.0, y: -80.0 }.clamped(WIDE, STAGE);
        assert_eq!((z.x, z.y), (-400.0, 0.0));
        // Taller than the stage too: both axes move.
        let z = Zoom { scale: 4.0, x: 100.0, y: -500.0 }.clamped(WIDE, STAGE);
        assert_eq!((z.x, z.y), (100.0, -300.0));
        // Nonsense in, something drawable out.
        let z = Zoom { scale: f32::NAN, x: f32::INFINITY, y: f32::NAN }.clamped(WIDE, STAGE);
        assert_eq!(z, Zoom::default());
        assert_eq!(Zoom { scale: 50.0, x: 0.0, y: 0.0 }.clamped(WIDE, STAGE).scale, MAX_ZOOM);
    }

    #[test]
    fn the_wheel_zooms_in_going_up_and_a_trackpad_is_gentler_per_event() {
        assert!(wheel_factor(&mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 }) > 1.0);
        assert!(wheel_factor(&mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 }) < 1.0);
        assert_eq!(wheel_factor(&mouse::ScrollDelta::Lines { x: 3.0, y: 0.0 }), 1.0);
        let pixel = wheel_factor(&mouse::ScrollDelta::Pixels { x: 0.0, y: 4.0 });
        assert!(pixel > 1.0 && pixel < 1.05, "{pixel}");
        assert_eq!(wheel_factor(&mouse::ScrollDelta::Pixels { x: 0.0, y: PIXELS_PER_DOUBLING }), 2.0);
    }

    #[test]
    fn the_label_says_fit_or_how_many_times() {
        assert_eq!(Zoom::default().label(), "Fit");
        assert_eq!(Zoom::default().stepped(ZOOM_STEP).label(), "1.4\u{d7}");
        assert_eq!(Zoom::default().stepped(ZOOM_STEP).stepped(ZOOM_STEP).label(), "2\u{d7}");
        assert_eq!(Zoom { scale: 2.0, ..Zoom::default() }.label(), "2\u{d7}");
        assert_eq!(Zoom { scale: 2.44, ..Zoom::default() }.label(), "2.4\u{d7}");
        assert_eq!(Zoom { scale: MAX_ZOOM, ..Zoom::default() }.label(), "8\u{d7}");
    }
}
