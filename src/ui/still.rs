//! Pictures of recordings, kept in memory no bigger than they are drawn.
//!
//! GPUI keeps every picture it was asked for until it's told to let go. The start screen's posters
//! and the timeline's thumbnails change with each folder and recording, so whoever stops showing
//! them gives them back (`release`), or memory grows with every recording opened.

use std::{collections::HashSet, path::Path, sync::Arc};

use gpui::{App, Asset, RenderImage, Window};
use image::{imageops, Frame};

/// What the cards of the start screen need, in pixels at 100%.
const SMALL: f32 = 216.;

/// The loader. GPUI's own keeps every picture at its full size, 2 MB each.
pub enum Still {}

/// A picture as it's kept: the file, and the height that is enough.
pub type Source = (Arc<Path>, u32);

impl Still {
    /// A poster, for a card or as the large first one.
    pub fn poster(path: &str, big: bool, window: &Window) -> Source {
        (Path::new(path).into(), if big { u32::MAX } else { (SMALL * window.scale_factor()).round() as u32 })
    }

    /// The source for a picture drawn `height` pixels tall at 100%.
    pub fn source(path: &str, height: f32, window: &Window) -> Source {
        (Path::new(path).into(), (height * window.scale_factor()).ceil() as u32)
    }

    /// The picture, if it was read already. If not, the view is drawn again once it was.
    pub fn at(source: &Source, window: &mut Window, cx: &mut App) -> Option<Arc<RenderImage>> {
        window.use_asset::<Still>(source, cx).flatten()
    }

    /// Forgets pictures that won't be drawn again, and frees the room they took on the GPU.
    /// `asked` holds every source that was asked for; those of `paths` leave it.
    pub fn release(paths: Vec<String>, asked: &mut HashSet<Source>, window: &mut Window, cx: &mut App) {
        let gone: HashSet<&Path> = paths.iter().map(Path::new).collect();
        asked.retain(|s| {
            if !gone.contains(s.0.as_ref()) {
                return true;
            }
            if let Some(Some(pic)) = cx.fetch_asset::<Still>(s) {
                window.drop_image(pic).ok();
            }
            cx.remove_asset::<Still>(s);
            false
        });
    }
}

impl Asset for Still {
    type Source = Source;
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
