//! The icons to choose from. They are drawn by `assets/icon/build.py`.
//!
//! The usual one belongs to the app itself, so macOS can show it dark, clear or
//! tinted. The others are pictures that are put in its place.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use gpui::{Image, ImageFormat};

use crate::native;

pub struct AppIcon {
    /// As in the settings file. The first one is the usual icon.
    pub name: &'static str,
    pub label: &'static str,
    pub small: Arc<Image>,
}

macro_rules! icons {
    ($($name:literal $label:literal,)*) => {
        /// The usual one first.
        pub static ALL: LazyLock<Vec<AppIcon>> = LazyLock::new(|| vec![$(AppIcon {
            name: $name,
            label: $label,
            small: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!(concat!("../../../assets/icon/small/", $name, ".png")).to_vec(),
            )),
        }),*]);
    };
}

icons! {
    "dakiya" "Dakiya",
    "letterbox" "Letterbox",
    "kabootar" "Kabootar",
    "da" "ड",
    "bicycle" "Bicycle",
    "jhola" "Jhola",
    "lantern" "Lantern",
    "tiger" "Tiger",
    "patang" "Patang",
    "sunrise" "Sunrise",
}

/// The icon called `name`, or the usual one.
pub fn index(name: Option<&str>) -> usize {
    ALL.iter().position(|i| Some(i.name) == name).unwrap_or(0)
}

/// Show an icon in the Dock.
pub fn apply(name: Option<&str>) {
    let icon = match index(name) {
        0 => None,
        i => Some(&ALL[i]),
    };
    // Outside of the app bundle there are only the small ones.
    let image = icon.map(|i| in_bundle(i.name).and_then(|p| std::fs::read(p).ok()).unwrap_or_else(|| i.small.bytes().to_vec()));
    native::set_app_icon(icon.map(|i| i.name), image.as_deref());
}

fn in_bundle(name: &str) -> Option<PathBuf> {
    let contents = std::env::current_exe().ok()?.parent()?.parent()?.to_owned();
    Some(contents.join("Resources/icons").join(format!("{name}.png")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_names_mean_the_usual_icon() {
        assert_eq!(index(None), 0);
        assert_eq!(index(Some("gone")), 0);
        assert_eq!(ALL[index(Some("tiger"))].label, "Tiger");
    }

    #[test]
    fn every_icon_has_a_large_picture() {
        for icon in ALL.iter() {
            let path = format!("{}/../../assets/icon/{}.png", env!("CARGO_MANIFEST_DIR"), icon.name);
            assert!(std::path::Path::new(&path).exists(), "{path}");
        }
    }
}
