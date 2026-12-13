use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Continuous,
    Single,
    Spread,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Continuous => "continuous",
            Self::Single => "single",
            Self::Spread => "spread",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Zoom {
    Fixed(f32),
    #[default]
    FitPage,
    FitWidth,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Reading {
    pub page: usize,
    pub fraction: f32,
    pub zoom: Zoom,
    pub mode: Mode,
    pub rotation: u8,
    pub bookmarks: Vec<usize>,
}

impl Reading {
    pub(crate) fn validate(&mut self) {
        self.fraction = self.fraction.clamp(0., 1.);
        if let Zoom::Fixed(scale) = &mut self.zoom {
            *scale = scale.clamp(0.1, 8.);
        }
        self.rotation %= 4;
        crate::bookmarks::normalize(&mut self.bookmarks);
    }
}
