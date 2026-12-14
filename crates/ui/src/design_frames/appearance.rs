//! Persisted visual properties shared by the design document and canvas.
//! Defaults preserve the appearance of boards written before this module.

use serde::{Deserialize, Serialize};

pub(super) const MAX_DECORATION: f32 = 1_000_000.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextWeight {
    #[default]
    Regular,
    Semibold,
    Bold,
}

impl TextWeight {
    pub(super) const ALL: [Self; 3] = [Self::Regular, Self::Semibold, Self::Bold];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Regular => "Regular",
            Self::Semibold => "Semibold",
            Self::Bold => "Bold",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAlignment {
    #[default]
    Left,
    Center,
    Right,
}

impl TextAlignment {
    pub(super) const ALL: [Self; 3] = [Self::Left, Self::Center, Self::Right];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Center => "Center",
            Self::Right => "Right",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFit {
    #[default]
    Cover,
    Contain,
}

impl ImageFit {
    pub(super) const ALL: [Self; 2] = [Self::Cover, Self::Contain];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Cover => "Cover",
            Self::Contain => "Contain",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stroke {
    /// 0xRRGGBB. The layer's opacity determines the stroke's alpha.
    pub color: u32,
    /// Inside stroke width, in design units.
    pub width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub radius: f32,
    pub opacity: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stroke: Option<Stroke>,
    pub text_weight: TextWeight,
    pub text_align: TextAlignment,
    pub image_fit: ImageFit,
    /// Normalized placement of the image within its available crop travel.
    pub focal_x: f32,
    pub focal_y: f32,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            radius: 0.,
            opacity: 1.,
            stroke: None,
            text_weight: TextWeight::Regular,
            text_align: TextAlignment::Left,
            image_fit: ImageFit::Cover,
            focal_x: 0.5,
            focal_y: 0.5,
        }
    }
}

impl Appearance {
    pub(super) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub(super) fn valid(self) -> bool {
        (0. ..=MAX_DECORATION).contains(&self.radius)
            && [self.opacity, self.focal_x, self.focal_y]
                .into_iter()
                .all(|v| (0. ..=1.).contains(&v))
            && self.stroke.is_none_or(|stroke| {
                stroke.color <= 0xffffff && stroke.width > 0. && stroke.width <= MAX_DECORATION
            })
    }
}

pub(super) fn parse_percent(text: &str, previous: f32) -> Option<f32> {
    let text = text.trim().trim_end_matches('%').trim();
    let typed: f32 = text.parse().ok()?;
    if !(0. ..=100.).contains(&typed) {
        return None;
    }
    // Applying an unrelated property must not round-trip through a formatted
    // percentage and nudge an existing fractional opacity or crop.
    Some(if typed == previous * 100. {
        previous
    } else {
        typed / 100.
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_and_partial_appearance_json_uses_legacy_defaults() {
        let absent: Appearance = serde_json::from_str("{}").unwrap();
        let partial: Appearance =
            serde_json::from_str(r#"{"opacity":0.7,"text_weight":"bold"}"#).unwrap();
        assert!(absent.is_default());
        assert_eq!(partial.opacity, 0.7);
        assert_eq!(partial.text_weight, TextWeight::Bold);
        assert_eq!(partial.text_align, TextAlignment::Left);
        assert_eq!(partial.image_fit, ImageFit::Cover);
        assert_eq!(partial.focal_x, 0.5);
    }

    #[test]
    fn persisted_visual_modes_round_trip_without_color_or_alpha_loss() {
        let appearance = Appearance {
            radius: 17.25,
            opacity: 0.75,
            stroke: Some(Stroke {
                width: 2.5,
                color: 0x81a8bf,
            }),
            text_weight: TextWeight::Semibold,
            text_align: TextAlignment::Right,
            image_fit: ImageFit::Contain,
            focal_x: 0.1,
            focal_y: 0.9,
        };
        let json = serde_json::to_string(&appearance).unwrap();
        assert!(appearance.valid());
        assert_eq!(
            serde_json::from_str::<Appearance>(&json).unwrap(),
            appearance
        );
    }

    #[test]
    fn validates_paint_limits_and_preserves_unmodified_percentages() {
        assert!(
            !Appearance {
                opacity: f32::NAN,
                ..Appearance::default()
            }
            .valid()
        );
        assert!(
            !Appearance {
                radius: -1.,
                ..Appearance::default()
            }
            .valid()
        );
        assert!(
            !Appearance {
                focal_y: 1.01,
                ..Appearance::default()
            }
            .valid()
        );
        assert!(
            !Appearance {
                stroke: Some(Stroke {
                    color: 0xff000000,
                    width: 2.
                }),
                ..Appearance::default()
            }
            .valid()
        );
        let previous = 0.498702228;
        assert_eq!(
            parse_percent(&(previous * 100_f32).to_string(), previous),
            Some(previous)
        );
        assert_eq!(parse_percent("75%", previous), Some(0.75));
        assert_eq!(parse_percent("101", previous), None);
    }
}
