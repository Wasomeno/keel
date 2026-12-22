//! Native, component-based editorial portraits for Team. Only typed recipe IDs
//! reach this renderer; path geometry is bundled, never supplied by a model.

mod motion;
use motion::Pose;
use std::time::Instant;

use gpui::{
    AnimationExt as _, AnyElement, Bounds, Hsla, PathBuilder, Pixels, Point, SpringAnimation,
    SpringConfig, Window, div, point, prelude::*, px,
};
use keel_proto::bots::{
    InkBeard, InkCollar, InkEyes, InkFace, InkGlasses, InkHair, InkMouth, InkNose, InkPortrait,
    InkTone,
};
use keel_theme::Tokens;

use super::{BotMood, is_dark};
use crate::style::{c, zpx};

#[derive(Clone, Copy)]
enum Segment {
    M(f32, f32),
    L(f32, f32),
    Q(f32, f32, f32, f32),
    C(f32, f32, f32, f32, f32, f32),
    Z,
}
use Segment::*;
include!("ink_paths.in");
include!("doctor_paths.in");

const RESPONSE: SpringConfig = SpringConfig::new(476., 44., 1.);

#[allow(clippy::too_many_arguments)]
pub(super) fn render(
    bot_id: &str,
    portrait: InkPortrait,
    is_creator: bool,
    mood: BotMood,
    logical_size: f32,
    stage: bool,
    clock_epoch: Instant,
    pop_at: Option<Instant>,
    t: Tokens,
    reduced: bool,
) -> AnyElement {
    let dim = zpx(logical_size);
    let base = div().size(dim).flex_none();
    let dark = is_dark(t.window);
    // Tiny idle avatars in sidebar stacks should never drive a frame loop.
    let animate = !reduced
        && mood != BotMood::Still
        && (stage || logical_size > 24. || mood != BotMood::Idle);
    let seed = (super::fnv1a(bot_id) % 1000) as f32 / 1000.;
    let picture = move |amount: f32| {
        gpui::canvas(
            move |_, _, _| (),
            move |bounds, _, window, _| {
                let mut pose = Pose::default();
                if animate {
                    window.request_animation_frame();
                    let now = Instant::now();
                    let seconds = now.saturating_duration_since(clock_epoch).as_secs_f32();
                    pose = Pose::sample(seconds, seed, amount, is_creator);
                    if let Some(at) = pop_at {
                        let age = now.saturating_duration_since(at).as_secs_f32();
                        if age < 0.52 {
                            // A small acknowledgement when the user changes a feature.
                            let nod = (age * std::f32::consts::PI / 0.52).sin().powi(2);
                            pose.head_y += 2.6 * nod;
                            pose.brow += nod;
                        }
                    }
                }
                paint(
                    window,
                    bounds,
                    portrait,
                    is_creator,
                    dark,
                    pose,
                    logical_size,
                );
            },
        )
        .size_full()
    };
    if !animate {
        return base.child(picture(0.)).into_any_element();
    }
    let target = match mood {
        BotMood::Working => 1.,
        BotMood::Awaiting => -1.,
        BotMood::Idle | BotMood::Still => 0.,
    };
    base.with_spring(
        gpui::ElementId::Name(format!("ink-portrait-{bot_id}-{logical_size}-{stage}").into()),
        SpringAnimation::new(RESPONSE).to(target).from(0.),
        move |el, amount: f32| el.child(picture(amount.clamp(-1., 1.))),
    )
    .into_any_element()
}

/// Frame a still detail using the same paths and complexion as the editor.
/// The viewport clips the rest of the portrait, including the shoulders.
pub(crate) fn feature_preview(mut portrait: InkPortrait, feature: &str, t: Tokens) -> AnyElement {
    let (center_y, span) = match feature {
        "Eyes" => {
            portrait.glasses = InkGlasses::None;
            (53., 66.)
        }
        "Glasses" => (54., 84.),
        "Nose" => {
            portrait.glasses = InkGlasses::None;
            (62., 28.)
        }
        "Mouth" => (75., 36.),
        "Beard" => (76., 85.),
        "Collar" => (103., 92.),
        "Hair" => (42., 114.),
        _ => (54., 136.),
    };
    let dark = is_dark(t.window);
    div().w(zpx(46.)).h(zpx(38.)).flex_none().overflow_hidden().rounded(zpx(6.))
        .child(gpui::canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let scale = f32::from(bounds.size.width) / span;
                let center = bounds.center();
                let side = px(scale * 128.);
                let origin = point(center.x - side / 2., center.y - px(scale * center_y));
                paint(window, Bounds::new(origin, gpui::size(side, side)),
                    portrait, false, dark, Pose::default(), 64.);
            },
        ).size_full())
        .into_any_element()
}

#[derive(Clone, Copy)]
struct Grid {
    origin: Point<Pixels>,
    scale: f32,
    sin: f32,
    cos: f32,
    stretch: f32,
}
impl Grid {
    fn at(self, x: f32, y: f32) -> Point<Pixels> {
        let (sn, cs) = (self.sin, self.cos);
        let y = y + (y - 121.) * self.stretch;
        let (dx, dy) = (x - 64., y - 86.);
        point(
            self.origin.x + px((64. + dx * cs - dy * sn) * self.scale),
            self.origin.y + px((86. + dx * sn + dy * cs) * self.scale),
        )
    }
    fn shape(self, w: &mut Window, segs: &[Segment], color: Hsla, width: f32) {
        let mut p = if width == 0. {
            PathBuilder::fill()
        } else {
            PathBuilder::stroke(px((width * self.scale).max(0.58)))
        };
        for seg in segs {
            match *seg {
                M(x, y) => p.move_to(self.at(x, y)),
                L(x, y) => p.line_to(self.at(x, y)),
                Q(a, b, x, y) => p.curve_to(self.at(x, y), self.at(a, b)),
                C(a, b, d, e, x, y) => {
                    p.cubic_bezier_to(self.at(x, y), self.at(a, b), self.at(d, e))
                }
                Z => p.close(),
            }
        }
        if let Ok(path) = p.build() {
            w.paint_path(path, color);
        }
    }
    fn circle(self, w: &mut Window, x: f32, y: f32, r: f32, color: Hsla, width: f32) {
        self.ellipse(w, x, y, r, r, color, width);
    }
    fn raised(mut self, amount: f32) -> Self {
        self.origin.y -= px(amount * self.scale);
        self
    }
    fn eye(self, w: &mut Window, x: f32, r: f32, pose: Pose, ink: Hsla) {
        let close = pose.blink.clamp(0., 1.);
        self.ellipse(
            w,
            x + pose.look_x,
            55. + pose.look_y + 0.65 * close,
            r + close,
            r + (0.85 - r) * close,
            ink,
            0.,
        );
    }
    #[allow(clippy::too_many_arguments)]
    fn ellipse(self, w: &mut Window, x: f32, y: f32, r: f32, ry: f32, color: Hsla, width: f32) {
        let k = r * 0.5522848;
        let ky = ry * 0.5522848;
        self.shape(
            w,
            &[
                M(x + r, y),
                C(x + r, y + ky, x + k, y + ry, x, y + ry),
                C(x - k, y + ry, x - r, y + ky, x - r, y),
                C(x - r, y - ky, x - k, y - ry, x, y - ry),
                C(x + k, y - ry, x + r, y - ky, x + r, y),
                Z,
            ],
            color,
            width,
        );
    }
}

fn paint(
    w: &mut Window,
    bounds: Bounds<Pixels>,
    p: InkPortrait,
    is_creator: bool,
    dark: bool,
    pose: Pose,
    logical_size: f32,
) {
    let dimension = f32::from(bounds.size.width.min(bounds.size.height));
    if dimension <= 0. {
        return;
    }
    let point = point(
        bounds.center().x - px(dimension / 2.),
        bounds.center().y - px(dimension / 2.),
    );
    let body = Grid {
        origin: point,
        scale: dimension / 128.,
        sin: 0.,
        cos: 1.,
        stretch: pose.breath * 0.042,
    };
    let (sin, cos) = pose.tilt.to_radians().sin_cos();
    let head = Grid {
        origin: gpui::point(point.x, point.y + px(pose.head_y * body.scale)),
        sin,
        cos,
        stretch: 0.,
        ..body
    };
    if is_creator {
        paint_doctor(w, body, head, dark, pose, logical_size);
        return;
    }
    let tiny = logical_size <= 24.;
    // Keep the ink and complexion consistent across themes.
    let ink = c(0x20211FFF);
    let paper = c(0xFFFEF9FF);
    let edge = c(0x999994FF);
    let skin = c(match p.tone {
        InkTone::Porcelain => 0xFFF9F0FF,
        InkTone::Beige => 0xE8BA95FF,
        InkTone::Umber => 0xBC8261FF,
    });

    let back = match p.hair {
        InkHair::Bob => Some(BOB_BACK),
        InkHair::Waves => Some(WAVES_BACK),
        InkHair::Bun => Some(BUN),
        _ => None,
    };
    let hair = match p.hair {
        InkHair::Coils => COILS,
        InkHair::Sweep => SWEEP,
        InkHair::Crop => CROP,
        InkHair::Bob => BOB_FRONT,
        InkHair::Waves => WAVES_FRONT,
        InkHair::Bun => BUN_FRONT,
        InkHair::Pixie => PIXIE,
    };
    let face = match p.face {
        InkFace::Round => ROUND,
        InkFace::Square => SQUARE,
        InkFace::Tapered => TAPERED,
        InkFace::Oval => OVAL,
    };
    // Paint the outline first so it never divides overlapping hair, ears and clothing.
    if dark {
        let rim = if tiny { 6. } else { 3.5 };
        if let Some(back) = back {
            head.shape(w, back, edge, rim);
        }
        head.shape(w, hair, edge, rim);
        head.shape(w, EAR, edge, 3. + rim);
        head.shape(w, face, edge, 3.5 + rim);
        match p.beard {
            InkBeard::None => {}
            InkBeard::Short => head.shape(w, BEARD_SHORT, edge, rim),
            InkBeard::Full => head.shape(w, BEARD_FULL, edge, rim),
        }
        body.shape(w, BODY, edge, rim);
    }
    if let Some(back) = back {
        head.shape(w, back, ink, 0.);
    }
    body.shape(w, BODY, ink, 0.);
    body.shape(w, NECK, skin, 0.);
    body.shape(w, NECK, ink, 3.);
    match p.collar {
        InkCollar::Crew => body.shape(w, CREW, paper, 2.4),
        InkCollar::Point => body.shape(w, POINT, paper, 0.),
        InkCollar::Lapel => {
            body.shape(w, LAPEL, paper, 0.);
            body.shape(w, LAPEL_MARK, paper, 2.3);
        }
    }
    head.shape(w, EAR, skin, 0.);
    head.shape(w, EAR, ink, 3.);
    head.shape(w, face, skin, 0.);
    head.shape(w, face, ink, 3.5);
    head.shape(w, hair, ink, 0.);

    if logical_size >= 48. {
        let highlight = match p.hair {
            InkHair::Sweep => Some(SWEEP_LINE),
            InkHair::Bob => Some(BOB_LINE),
            InkHair::Waves => Some(WAVES_LINE),
            InkHair::Bun => Some(BUN_LINE),
            _ => None,
        };
        if let Some(line) = highlight {
            head.shape(w, line, paper, 1.9);
        }
    }

    if p.eyes == InkEyes::Relaxed && !tiny {
        if p.glasses == InkGlasses::Square {
            head.raised(pose.brow * 0.6 - pose.blink)
                .shape(w, LIDS, ink, 0.);
        } else {
            head.raised(pose.brow * 0.6 - pose.blink)
                .shape(w, RELAXED, ink, 0.);
        }
    } else {
        if p.eyes == InkEyes::Focused && !tiny && p.glasses == InkGlasses::None {
            head.raised(pose.brow).shape(w, FOCUSED, ink, 0.);
        }
        let radius = if p.eyes == InkEyes::Open { 3.1 } else { 2.6 };
        for x in [50., 78.] {
            head.eye(w, x, radius, pose, ink);
        }
    }
    match p.glasses {
        InkGlasses::None => {}
        InkGlasses::Round => {
            for x in [50., 78.] {
                head.circle(w, x, 55., 9.8, ink, 3.);
            }
            head.shape(w, ROUND_BRIDGE, ink, 3.);
        }
        InkGlasses::Square => {
            for x in [50., 78.] {
                let l = x - 10.;
                let r = x + 10.;
                head.shape(
                    w,
                    &[
                        M(l + 4., 48.),
                        L(r - 4., 48.),
                        Q(r, 48., r, 52.),
                        L(r, 58.),
                        Q(r, 62., r - 4., 62.),
                        L(l + 4., 62.),
                        Q(l, 62., l, 58.),
                        L(l, 52.),
                        Q(l, 48., l + 4., 48.),
                        Z,
                    ],
                    ink,
                    3.,
                );
            }
            head.shape(w, SQUARE_BRIDGE, ink, 3.);
        }
    }
    if !tiny {
        let nose = match p.nose {
            InkNose::Angle => NOSE_ANGLE,
            InkNose::Soft => NOSE_SOFT,
            InkNose::Small => NOSE_SMALL,
        };
        head.shape(w, nose, ink, 2.5);
    }
    match p.beard {
        InkBeard::None => {}
        InkBeard::Short => head.shape(w, BEARD_SHORT, ink, 0.),
        InkBeard::Full => {
            head.shape(w, BEARD_FULL, ink, 0.);
            head.shape(w, BEARD_PAPER, skin, 0.);
        }
    }
    let mouth = match p.mouth {
        InkMouth::Neutral => MOUTH_NEUTRAL,
        InkMouth::QuietSmile => MOUTH_QUIET,
        InkMouth::WarmSmile => MOUTH_WARM,
    };
    head.shape(w, mouth, ink, 2.6);
}

/// An original older doctor silhouette. The protected Team guide has his own
/// ink recipe, but shares the ordinary portrait's state-driven nod and grid.
fn paint_doctor(w: &mut Window, body: Grid, head: Grid, dark: bool, pose: Pose, logical_size: f32) {
    let ink = c(0x20211FFF);
    let paper = c(if dark { 0xE4E5DCFF } else { 0xFBFAF2FF });
    let face = c(if dark { 0xE7C8AAFF } else { 0xF8DFC6FF });
    let silver = c(if dark { 0xCFD3CDFF } else { 0xE3E4DBFF });
    let vest = c(if dark { 0x656C64FF } else { 0x65766FFF });
    let scope = c(if dark { 0x4A776BFF } else { 0x416B5FFF });
    let age = c(if dark { 0x9F7C63FF } else { 0xA48066FF });
    let engraving = c(if dark { 0x8A9187FF } else { 0x9D9F94FF });
    let outlined = |w: &mut Window, grid: Grid, path: &[Segment], color, width| {
        grid.shape(w, path, color, 0.);
        grid.shape(w, path, ink, width);
    };

    outlined(w, body, DR_COAT, paper, 3.4);
    body.shape(w, DR_VEST, vest, 0.);
    body.shape(w, DR_LAPELS, ink, 2.85);
    if logical_size >= 40. {
        body.shape(w, DR_SCOPE, scope, 3.35);
        body.shape(w, DR_SCOPE_DETAIL, ink, 2.4);
        body.circle(w, 85., 108., 3.5, scope, 0.);
        body.circle(w, 85., 108., 3.5, ink, 1.6);
    }

    outlined(w, head, DR_HAIR_LEFT, silver, 3.1);
    outlined(w, head, DR_HAIR_RIGHT, silver, 3.1);
    for x in [37., 91.] {
        head.circle(w, x, 57., 6., face, 0.);
        head.circle(w, x, 57., 6., ink, 3.0);
    }
    outlined(w, head, DR_FACE, face, 3.25);
    if logical_size >= 56. {
        head.shape(w, DR_HAIR_LINES, engraving, 1.95);
        head.shape(w, DR_AGE_LINES, age, 1.75);
        head.raised(pose.brow).shape(w, DR_BROWS, ink, 2.6);
    }
    if logical_size >= 32. {
        head.shape(w, NOSE_SOFT, ink, 2.5);
    }
    head.shape(w, DR_MOUTH, ink, 2.6);
    outlined(w, head, DR_MOUSTACHE, silver, 2.55);

    // Lenses and a clear, unfussy gaze are readable even in sidebar sizes.
    // Move the pupils with the nod, not the coat or the stethoscope.
    for x in [52., 76.] {
        head.circle(w, x, 55., 8.7, ink, 3.4);
        head.eye(w, x, 2.65, pose, ink);
    }
    head.shape(w, DR_BRIDGE, ink, 3.);
}
