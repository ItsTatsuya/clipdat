//! Pictures of recordings, kept in memory no bigger than they are drawn.

use std::{path::Path, sync::Arc};

use gpui::{App, Asset, RenderImage, Window};
use image::{imageops, Frame};

/// What the cards of the start screen need, in pixels at 100%.
const SMALL: f32 = 216.;

/// The loader. GPUI's own keeps every picture at its full size, 2 MB each.
pub enum Still {}

impl Still {
    /// The picture, if it was read already. If not, the view is drawn again once it was.
    pub fn get(path: &str, big: bool, window: &mut Window, cx: &mut App) -> Option<Arc<RenderImage>> {
        let height = if big { u32::MAX } else { (SMALL * window.scale_factor()).round() as u32 };
        window.use_asset::<Still>(&(Path::new(path).into(), height), cx).flatten()
    }
}

impl Asset for Still {
    /// The file, and the height that is enough.
    type Source = (Arc<Path>, u32);
    type Output = Option<Arc<RenderImage>>;

    fn load((path, height): Self::Source, _: &mut App) -> impl std::future::Future<Output = Self::Output> + Send + 'static {
        read(path, height)
    }
}

async fn read(path: Arc<Path>, height: u32) -> Option<Arc<RenderImage>> {
    let mut pic = image::load_from_memory_with_format(&std::fs::read(path).ok()?, image::ImageFormat::Jpeg).ok()?;
    if pic.height() > height {
        let width = (pic.width() as f32 * height as f32 / pic.height() as f32).round().max(1.) as u32;
        pic = imageops::thumbnail(&pic.into_rgb8(), width, height).into();
    }
    let mut pic = pic.into_rgba8();
    // GPUI wants BGRA.
    pic.pixels_mut().for_each(|p| p.0.swap(0, 2));
    Some(Arc::new(RenderImage::new(vec![Frame::new(pic)])))
}
