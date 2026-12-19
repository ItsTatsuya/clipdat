//! Two-tone icon set: the part that carries the meaning is solid, the rest is faded. Served as `icons/<name>.svg`,
//! with gpui-component's bundled icons as a fallback.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

fn body(name: &str) -> Option<&'static str> {
    Some(match name {
        "home" => r#"<rect class="f" x="3.5" y="3.5" width="7.6" height="7.6" rx="2.2"/><rect class="f d" x="12.9" y="3.5" width="7.6" height="7.6" rx="2.2"/><rect class="f d" x="3.5" y="12.9" width="7.6" height="7.6" rx="2.2"/><rect class="f" x="12.9" y="12.9" width="7.6" height="7.6" rx="2.2"/>"#,
        "folder" => r#"<path class="f d" d="M3 7.2C3 5.7 4.2 4.5 5.7 4.5h3.2c.8 0 1.5.3 2 .9l1.2 1.4h6.2c1.5 0 2.7 1.2 2.7 2.7v.9H3z"/><path class="f" d="M3 11.6h18v5.2c0 1.5-1.2 2.7-2.7 2.7H5.7A2.7 2.7 0 0 1 3 16.8z"/>"#,
        "tune" => r#"<path class="d" d="M6 14v6M12 18v2M18 12v8"/><path d="M6 4v6M12 4v10M18 4v4M3.5 10h5M9.5 14h5M15.5 8h5"/>"#,
        "lanes" => r#"<path class="d" d="M4 10v4M20 10v4"/><path d="M8 7v10M12 4v16M16 8v8"/>"#,
        "down" => r#"<path d="M6 8.5 12 14l6-5.5"/><path class="d" d="M6 18.500h12"/>"#,
        "full" => r#"<path d="M4.5 9V7A2.5 2.5 0 0 1 7 4.500h2M19.5 15v2a2.5 2.5 0 0 1-2.5 2.500h-2"/><path class="d" d="M15 4.500h2A2.5 2.5 0 0 1 19.5 7v2M9 19.500H7A2.5 2.5 0 0 1 4.5 17v-2"/>"#,
        "rew" => r#"<path class="f" d="M11.5 7.200v9.600c0 1-1.2 1.6-2 .9l-5.7-4.800c-.6-.5-.6-1.4 0-1.900l5.7-4.800c.8-.6 2 0 2 1z"/><path class="f d" d="M20.5 7.200v9.600c0 1-1.2 1.6-2 .9l-5.7-4.800c-.6-.5-.6-1.4 0-1.900l5.7-4.800c.8-.6 2 0 2 1z"/>"#,
        "ff" => r#"<path class="f d" d="M3.5 7.200v9.600c0 1 1.2 1.6 2 .9l5.7-4.800c.6-.5.6-1.4 0-1.900L5.5 6.200c-.8-.6-2 0-2 1z"/><path class="f" d="M12.5 7.200v9.600c0 1 1.2 1.6 2 .9l5.7-4.800c.6-.5.6-1.4 0-1.900l-5.7-4.800c-.8-.6-2 0-2 1z"/>"#,
        "vol" => r#"<path class="f" d="M4 9.800v4.400c0 .8.6 1.3 1.3 1.300h2.500l4 3.400c.7.6 1.7.1 1.7-.8V5.900c0-.9-1-1.4-1.7-.8l-4 3.400H5.300C4.6 8.5 4 9 4 9.800z"/><path class="d" d="M16.5 9a4.3 4.3 0 0 1 0 6M19 6.500a7.8 7.8 0 0 1 0 11"/>"#,
        "mute" => r#"<path class="f d" d="M4 9.800v4.400c0 .8.6 1.3 1.3 1.300h2.500l4 3.400c.7.6 1.7.1 1.7-.8V5.900c0-.9-1-1.4-1.7-.8l-4 3.400H5.300C4.6 8.5 4 9 4 9.800z"/><path d="M17 9.800l4 4.400M21 9.800l-4 4.4"/>"#,
        "gear" => r#"<path class="f d" d="M10.3 3.500h3.400l.6 2.4 1.7 1 2.4-.7 1.7 2.9-1.8 1.700v2.400l1.8 1.7-1.7 2.9-2.4-.7-1.7 1-.6 2.400h-3.400l-.6-2.4-1.7-1-2.4.7-1.7-2.9 1.8-1.700v-2.400L3.9 9.100l1.7-2.9 2.4.7 1.7-1z"/><circle cx="12" cy="12" r="3"/>"#,
        "plus" => r#"<path class="d" d="M4.5 12h15"/><path d="M12 4.5v15"/>"#,
        "minus" => r#"<path d="M4.5 12h15"/>"#,
        "loop" => r#"<path d="M4.5 12.5A7.5 7.5 0 0 1 17.300 6.800M17.500 3.500v3.600h-3.600"/><path class="d" d="M19.500 11.500A7.5 7.5 0 0 1 6.700 17.200M6.500 20.500v-3.600h3.600"/>"#,
        "play" => r#"<path class="f" d="M7 5.6c0-1.3 1.4-2.1 2.5-1.4l9.6 6.4c1 .7 1 2.1 0 2.8l-9.6 6.4C8.4 20.5 7 19.7 7 18.400z"/>"#,
        "pause" => r#"<rect class="f" x="6" y="4.5" width="4.4" height="15" rx="1.6"/><rect class="f d" x="13.6" y="4.5" width="4.4" height="15" rx="1.6"/>"#,
        "undo" => r#"<path d="M8.5 5 4.5 9l4 4"/><path class="d" d="M4.5 9H14a5.5 5.5 0 0 1 0 11h-3.5"/>"#,
        "redo" => r#"<path d="M15.5 5l4 4-4 4"/><path class="d" d="M19.5 9H10a5.5 5.5 0 0 0 0 11h3.5"/>"#,
        "prev" => r#"<path class="f" d="M19 7v10c0 1.2-1.3 1.9-2.3 1.200l-7-5c-.8-.6-.8-1.8 0-2.400l7-5C17.7 5.1 19 5.8 19 7z"/><path d="M6 6v12" stroke-width="2"/>"#,
        "next" => r#"<path class="f" d="M5 7v10c0 1.2 1.3 1.900 2.300 1.200l7-5c.8-.6.8-1.8 0-2.400l-7-5C6.3 5.1 5 5.8 5 7z"/><path d="M18 6v12" stroke-width="2"/>"#,
        "list" => r#"<path class="d" d="M4.5 6.5h.01M4.5 12h.01M4.5 17.5h.01" stroke-width="2.4"/><path d="M9 6.500h10.500M9 12h10.500M9 17.500h10.500"/>"#,
        // One picture back and ahead: a frame with an arrow. "prev" and "next" jump much further.
        "stepb" => r#"<rect class="f d" x="13" y="5" width="7.5" height="14" rx="2"/><path d="M8.5 7.5 4 12l4.5 4.5"/>"#,
        "stepf" => r#"<rect class="f d" x="3.5" y="5" width="7.5" height="14" rx="2"/><path d="M15.5 7.500l4.5 4.5-4.5 4.500"/>"#,
        "in" => r#"<path class="d" d="M9.5 4H8a3 3 0 0 0-3 3v10a3 3 0 0 0 3 3h1.5"/><path d="M20 12h-9M14.5 8.5 11 12l3.5 3.5"/>"#,
        "out" => r#"<path class="d" d="M14.5 4H16a3 3 0 0 1 3 3v10a3 3 0 0 1-3 3h-1.5"/><path d="M4 12h9M9.5 8.5 13 12l-3.5 3.5"/>"#,
        "scissors" => r#"<circle class="d" cx="6.5" cy="7" r="2.8"/><circle class="d" cx="6.5" cy="17" r="2.8"/><path d="M8.8 8.7 19.5 17M8.8 15.3 19.5 7"/>"#,
        "update" => r#"<path class="d" d="M5 14.5v2.7C5 18.7 6.3 20 7.8 20h8.4c1.500 0 2.8-1.3 2.8-2.8v-2.7"/><path d="M12 4.5V15M8 11.200l4 3.900 4-3.900"/>"#,
        "export" => r#"<path class="d" d="M5 14.500v2.700C5 18.7 6.3 20 7.8 20h8.400c1.5 0 2.8-1.3 2.8-2.800v-2.7"/><path d="M12 15V4.500M8 8.300l4-3.9 4 3.9"/>"#,
        "check" => r#"<path d="M5.5 12.800l4 4L18.5 7.5"/>"#,
        "chev" => r#"<path d="M8.5 9.5 12 6l3.5 3.5"/><path class="d" d="M8.5 14.5 12 18l3.5-3.5"/>"#,
        "x" => r#"<path d="M6.5 6.500l11 11M17.5 6.500l-11 11"/>"#,
        "unfull" => r#"<path d="M9 4.5v2A2.5 2.5 0 0 1 6.5 9h-2M15 19.5v-2a2.5 2.5 0 0 1 2.5-2.5h2"/><path class="d" d="M19.5 9h-2A2.5 2.5 0 0 1 15 6.5v-2M4.5 15h2A2.5 2.5 0 0 1 9 17.5v2"/>"#,
        "zoom" => r#"<circle class="f d" cx="10.5" cy="10.5" r="6.5"/><circle cx="10.5" cy="10.5" r="6.5"/><path d="M15.5 15.5 20 20"/>"#,
        "bolt" => r#"<path class="f" d="M13.4 2.6 4.6 13.2c-.4.5 0 1.3.6 1.3H11l-1 6.9c-.1.7.8 1.1 1.3.5l8.8-10.6c.4-.5 0-1.3-.6-1.3H13.6l1.1-6.9c.1-.7-.8-1.1-1.3-.5z"/>"#,
        "info" => r#"<circle class="f d" cx="12" cy="12" r="9"/><path d="M12 16.5v-5M12 7.8v.1" stroke-width="2"/>"#,
        "warn" => r#"<path class="f d" d="M10.3 4.4 3 17.3c-.8 1.3.2 2.9 1.7 2.9h14.6c1.5 0 2.5-1.6 1.7-2.9L13.7 4.4c-.8-1.3-2.6-1.3-3.4 0z"/><path d="M12 9.5v4M12 16.7v.1" stroke-width="2"/>"#,
        "kbd" => r#"<rect class="f d" x="2.5" y="5.5" width="19" height="13" rx="3.5"/><path d="M7 10h.01M11 10h.01M15 10h.01M17.5 10h.01M8 14.5h8" stroke-width="1.9"/>"#,
        "copy" => r#"<rect class="f" x="8.5" y="8.5" width="12" height="12" rx="3"/><path class="f d" d="M6 3.500h7c1.4 0 2.5 1.1 2.5 2.500v.8H9.500a2.7 2.7 0 0 0-2.7 2.700v6H6A2.5 2.5 0 0 1 3.5 13V6C3.5 4.6 4.6 3.5 6 3.500z"/>"#,
        "film" => r#"<rect class="f d" x="3" y="4" width="18" height="16" rx="4"/><path class="f" d="M10 8.900v6.200c0 .8.900 1.300 1.500.8l4.300-3.100c.5-.4.5-1.200 0-1.600l-4.300-3.100c-.6-.5-1.500 0-1.500.8z"/>"#,
        "stop" => r#"<rect class="f" x="6" y="6" width="12" height="12" rx="3"/>"#,
        "min" => r#"<path d="M5 12h14" stroke-width="1.3"/>"#,
        "max" => r#"<rect x="5.5" y="5.5" width="13" height="13" rx="3" stroke-width="1.3"/>"#,
        "restore" => r#"<rect x="5.5" y="8.5" width="10" height="10" rx="2.5" stroke-width="1.3"/><path d="M9 5.5h6.5a3 3 0 0 1 3 3V15" stroke-width="1.3"/>"#,
        "close" => r#"<path d="M6 6l12 12M18 6L6 18" stroke-width="1.3"/>"#,
        // Brand mark (assets/brand/mark.svg): a play button, and the playhead that cuts it in its own colour.
        "logo" => r#"<path d="M3.8 2.9 L7.2 4.64 L7.2 19.36 L3.8 21.1 Z M14.3 8.27 L21.6 12 L14.3 15.73 Z" fill="white" stroke-width="1.6"/>"#,
        "logo-cut" => r#"<path d="M11 2.5 L11 21.5" stroke-width="2"/>"#,
        _ => return None,
    })
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(name) = path.strip_prefix("clipdat/").and_then(|p| p.strip_suffix(".svg")) {
            if let Some(b) = body(name) {
                // `f` is filled, `d` is the faded part.
                let b = b
                    .replace(r#"class="f d""#, r#"fill="white" stroke="none" opacity=".42""#)
                    .replace(r#"class="f""#, r#"fill="white" stroke="none""#)
                    .replace(r#"class="d""#, r#"opacity=".42""#);
                let svg = format!(
                    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">{b}</svg>"##
                );
                return Ok(Some(Cow::Owned(svg.into_bytes())));
            }
            return Ok(None);
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}

/// Asset path for one of our icons.
pub fn icon(name: &str) -> SharedString {
    format!("clipdat/{name}.svg").into()
}
