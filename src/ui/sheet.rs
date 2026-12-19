//! Export options: a panel above the dock with the format, sound, file name and the encoder details.

use gpui::{div, prelude::*, rgb, AnyElement, Context, Div, SharedString, Window};

use super::{
    app::{Clipdat, Drag, Opt, GAP, MAX_GAIN, TITLEBAR_H, TRACK_VOLUME},
    theme::*,
    widgets::*,
};
use crate::{
    backend::{
        export::{self, Adv},
        settings::{Codec, Mode},
    },
};

pub const OPTIONS_W: f32 = 400.0;

impl Clipdat {
    fn has_encoder(&self, c: Codec) -> bool {
        self.gpu.as_ref().map(|g| g.encoders.iter().any(|e| e == &format!("{}_nvenc", c.id()))).unwrap_or(true)
    }

    pub fn gpu_name(&self) -> Option<String> {
        self.gpu.as_ref()?.adapters.iter().find(|a| a.to_lowercase().contains("nvidia")).map(|n| {
            n.trim_start_matches("NVIDIA ").trim_start_matches("GeForce ").to_string()
        })
    }

    pub fn options(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Above the dock's bottom row.
        let bottom = GAP + 64. + 14.;
        let room = un(window.viewport_size().height) - TITLEBAR_H - bottom;
        let lossless = self.mode == Mode::Lossless;
        let audio_only = self.mode == Mode::Audio;
        let advanced = self.advanced(cx);
        div()
            .id("options")
            .occlude()
            .absolute()
            .right(px(GAP + 14.))
            .bottom(px(bottom - 10. * (1. - self.sheet_e)))
            .opacity(self.sheet_e)
            .w(px(OPTIONS_W))
            .shadow_lg()
            .rounded(px(20.))
            .children(panel_face(20.))
            .child(
                div()
                    .relative()
                    .h(px(50.))
                    .mx(px(1.))
                    .mt(px(1.))
                    .pl(px(18.))
                    .pr(px(9.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .rounded_t(px(19.))
                    .bg(rgb(0x353537))
                    .child("Options")
                    .child(self.ib("opts-x", "x", 19., 34., cx, |this, _, _| this.sheet_open = false).map(tip("Close", &["Esc"]))),
            )
            .child(
                self.scroller("options-body", div().id("options-body").relative().max_h(px((room - 61.).max(160.))).mb(px(10.)), div()
                    .px(px(18.))
                    .py(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .when(!lossless && !audio_only, |d| d.child(self.format_section(cx)))
                    .when(audio_only, |d| d.child(self.audio_format_section(cx)))
                    .when(lossless, |d| {
                        let a = &self.settings.adv;
                        let picked = a.picked_tracks(self.audio_track_count());
                        // As `export::audio_args` decides it.
                        let sound = a.mixes(&picked) || (a.loudnorm && !picked.is_empty()) || picked.iter().any(|t| a.volume(*t) != 0.0);
                        d.child(note("check", text2(), if sound {
                            "The picture stays as it is, and it's done in seconds. Only the sound is made anew, for the changes to it. The format can't be changed"
                        } else {
                            "The recording as it is: same quality, done in seconds. The format can't be changed"
                        }))
                    })
                    .when(self.mode == Mode::Size, |d| d.child(self.size_overrides(cx)))
                    .when(self.mode == Mode::Quality, |d| d.child(self.quality_overrides(cx)))
                    .when(self.segs.len() > 1, |d| {
                        d.child(div().child(section_title("Parts")).child(self.seg(
                            "merge",
                            self.merge,
                            vec![(true, "Join into one".into(), false), (false, "Separate files".into(), false)],
                            true,
                            cx,
                            |this, v| this.merge = v,
                        )))
                    })
                    .when(self.audio_track_count() > 0, |d| d.child(self.volume_section(cx)))
                    .child(
                        div()
                            .child(section_title("File name"))
                            .child(text_box(&self.name_input))
                            .child(div().mt(px(6.)).text_size(tx(13.)).text_color(text3()).child(format!("{}.{}", self.default_name(cx), export::extension(&self.build_request(cx))))),
                    )
                    .when(self.mode == Mode::Size, |d| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.))
                                .child("Custom size limit (MB)")
                                .child(div().w(px(90.)).child(text_box(&self.limit_input))),
                        )
                    })
                    .child(
                        div()
                            .child(self.toggle_row("sw-copy", "Copy to clipboard", None, self.settings.copy_clipboard, cx, |this, v| this.settings.copy_clipboard = v))
                            .child(self.toggle_row("sw-reveal", "Show in folder", None, self.settings.reveal, cx, |this, v| this.settings.reveal = v)),
                    )
                    .child(advanced)),
            )
    }

    /// The file an audio-only export makes.
    fn audio_format_section(&self, cx: &mut Context<Self>) -> Div {
        let picked: &'static str = export::AUDIO_FORMATS.iter().map(|f| f.0).find(|f| *f == self.settings.adv.audio_format).unwrap_or("mp3");
        div()
            .child(section_title("Format"))
            .child(self.seg(
                "audio-format",
                picked,
                export::AUDIO_FORMATS.iter().map(|f| (f.0, f.1.to_uppercase().into(), false)).collect(),
                true,
                cx,
                |this, v: &'static str| this.settings.adv.audio_format = v.into(),
            ))
            .child(div().mt(px(9.)).text_size(tx(13.)).text_color(text3()).child(match picked {
                "m4a" => "AAC. Small, and plays on phones and in browsers",
                "wav" => "Not compressed. Big, for editing",
                "flac" => "Compressed without losing anything. For editing and archiving",
                _ => "Plays everywhere",
            }))
    }

    fn format_section(&self, cx: &mut Context<Self>) -> Div {
        div()
            .child(section_title("Format"))
            .child(self.seg(
                "codec",
                self.codec,
                Codec::ALL.into_iter().map(|c| (c, c.label().into(), !self.has_encoder(c))).collect(),
                true,
                cx,
                |this, c| {
                    this.codec = c;
                    if c == Codec::H264 {
                        // Keep advanced options valid for the codec. The other way around, an H.264
                        // profile stays as it is: `profile_for` knows what to use instead.
                        let a = &mut this.settings.adv;
                        a.profile = export::profile_for("h264", &a.profile).into();
                        a.depth = 8;
                    }
                },
            ))
            .child(div().mt(px(9.)).text_size(tx(13.)).text_color(text3()).child(match self.codec {
                _ if self.gpu.is_some() && self.gpu_name().is_none() => "Exporting needs an NVIDIA graphics card, and none was found",
                Codec::H264 => "Plays everywhere",
                Codec::Hevc => "Sharper at the same size, but slower to export. Many browsers and chat apps can't play it",
                Codec::Av1 => "Sharper at the same size, but slower to export. Older phones can't play it",
            }))
    }

    /// Overrides for what a size limit would pick.
    fn size_overrides(&self, cx: &mut Context<Self>) -> Div {
        let (h, f) = self.info.as_ref().map_or((1080, 60), |i| (i.height, i.fps.round() as u32));
        let mut res = vec![(0u32, Opt::new("Auto").desc("The sharpest for this footage"))];
        res.extend([h].into_iter().chain([2160, 1440, 1080, 720, 540, 480].into_iter().filter(|x| *x < h)).map(|x| (x, Opt::new(format!("{x}p")))));
        let mut fps = vec![(0u32, Opt::new("Auto").desc("60 while it can"))];
        if f > 60 {
            fps.push((f, Opt::new(format!("{f} fps")).desc("Same as the recording")));
        }
        fps.extend([(60u32, "Smoother"), (30, "Sharper frames")].into_iter().filter(|(x, _)| *x <= f).map(|(x, d)| (x, Opt::new(format!("{x} fps")).desc(d))));
        div()
            .flex()
            .gap(px(14.))
            .child(div().flex_1().child(self.dd_field("Resolution", "s-res", res, self.wish.height, cx, |this, v| this.wish.height = v)))
            .child(div().flex_1().child(self.dd_field("Frame rate", "s-fps", fps, self.wish.fps, cx, |this, v| this.wish.fps = v)))
    }

    fn quality_overrides(&self, cx: &mut Context<Self>) -> Div {
        let i = self.info.as_ref();
        let h = i.map(|i| i.height).unwrap_or(1080);
        let f = i.map(|i| i.fps.round() as u32).unwrap_or(60);
        let mut res = vec![(0u32, Opt::new(format!("{h}p")).desc("Same as the recording"))];
        res.extend([2160u32, 1440, 1080, 720, 480].into_iter().filter(|x| *x < h).map(|x| (x, Opt::new(format!("{x}p")))));
        let mut fps = vec![(0u32, Opt::new(format!("{f} fps")).desc("Same as the recording"))];
        fps.extend([120u32, 60, 30].into_iter().filter(|x| *x < f).map(|x| (x, Opt::new(format!("{x} fps")))));
        div()
            .flex()
            .gap(px(14.))
            .child(div().flex_1().child(self.dd_field("Resolution", "q-res", res, self.q_res, cx, |this, v| this.q_res = v)))
            .child(div().flex_1().child(self.dd_field("Frame rate", "q-fps", fps, self.q_fps, cx, |this, v| this.q_fps = v)))
    }

    /// How loud each track is in the clip, and whether the tracks are mixed.
    fn volume_section(&self, cx: &mut Context<Self>) -> Div {
        let n = self.audio_track_count().min(TRACK_VOLUME.len());
        let adv = &self.settings.adv;
        let picked = adv.picked_tracks(self.audio_track_count());
        div()
            .child(div().mb(px(4.)).child("Volume in the clip"))
            .children((0..n).map(|i| {
                let db = adv.volume(i);
                // A track that isn't in the clip: its volume changes nothing.
                div()
                    .when(!picked.contains(&i), |d| d.opacity(0.45))
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .w(px(104.))
                            .flex_none()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(if picked.contains(&i) { text() } else { text2() })
                            .child(self.track_name(i)),
                    )
                    .child(self.slider(TRACK_VOLUME[i], (db / MAX_GAIN / 2.0 + 0.5) as f32, Drag::TrackVolume(i), cx))
                    .child(badge(match db {
                        0.0 => "0 dB".to_string(),
                        v => format!("{}{} dB", if v > 0.0 { "+" } else { "−" }, v.abs()),
                    }).w(px(66.)).flex_none())
            }))
            .when(picked.len() > 1 && self.mode == Mode::Audio, |d| {
                d.child(div().mt(px(8.)).text_size(tx(13.)).text_color(text3()).child("Mixed into one track"))
            })
            .when(picked.len() > 1 && self.mode != Mode::Audio, |d| {
                d.child(div().mt(px(12.)).child(section_title("Audio tracks")).child(self.seg(
                    "mix",
                    adv.mix,
                    vec![(true, "Mix together".into(), false), (false, "Keep separate".into(), false)],
                    true,
                    cx,
                    |this, v| this.set_mix(v),
                )))
                .when(!adv.mix, |d| d.child(div().mt(px(8.)).text_size(tx(13.)).text_color(text3()).child("Most players only play the first track")))
            })
    }

    fn advanced(&mut self, cx: &mut Context<Self>) -> Div {
        let defaults = Adv::default();
        let a = self.settings.adv.clone();
        let changed = adv_diff(&a, &defaults);
        let open = self.settings.adv_open as u8 as f32;
        let open = self.glide("adv-open", open, open, 220);
        let h = self.hover(&"adv-h".into());
        let header = div()
            .id("adv-h")
            .relative()
            .h(px(40.))
            .pl(px(12.))
            .pr(px(10.))
            .flex()
            .items_center()
            .gap(px(9.))
            .cursor_pointer()
            .map(self.hoverable("adv-h".into()))
            .children(btn_face(14., h))
            .child(div().child("More options"))
            .child(div().flex_1())
            .when(changed > 0, |d| d.child(div().text_size(tx(13.)).text_color(text2()).child(format!("{changed} changed"))))
            .child(chevron(open))
            .on_click(cx.listener(|this, _, _, cx| {
                this.settings.adv_open = !this.settings.adv_open;
                this.changed(cx);
            }));
        let body = (open > 0.).then(|| self.advanced_body(a, cx));
        div().child(header).when_some(body, |d, body| d.child(self.unfold("adv-body", open, body)))
    }

    fn advanced_body(&mut self, a: Adv, cx: &mut Context<Self>) -> Div {
        let size_mode = self.mode == Mode::Size;
        let h264 = self.codec == Codec::H264;
        let tracks = self.info.as_ref().map(|i| i.audio.clone()).unwrap_or_default();

        // Saved presets.
        let builtin: Vec<(&str, &str, Adv)> = vec![
            ("Default", "Tuned on real game recordings", Adv::default()),
            ("Fast", "P3, no multipass, quickest exports", Adv { preset: "p3".into(), tune: "hq_std".into(), multipass: "disabled".into(), lookahead: 8, ..Adv::default() }),
        ];
        let mut preset_items: Vec<(String, Opt)> = builtin.iter().map(|(n, d, _)| (format!("b:{n}"), Opt::new(*n).desc(*d).group("Built-in"))).collect();
        preset_items.extend(self.settings.presets.iter().map(|p| (format!("u:{}", p.name), Opt::new(p.name.clone()).group("Saved"))));
        let current = builtin
            .iter()
            .find(|(_, _, adv)| adv_eq_ignoring_extra(&keep_clip_options(adv.clone(), &a), &a))
            .map(|(n, _, _)| format!("b:{n}"))
            .or_else(|| self.settings.presets.iter().find(|p| adv_eq_ignoring_extra(&keep_clip_options(p.adv.clone(), &a), &a)).map(|p| format!("u:{}", p.name)))
            .unwrap_or_default();
        if current.is_empty() {
            preset_items.push((String::new(), Opt::new("Custom").desc("Your current settings").disabled_if(true, "Your current settings").group(if self.settings.presets.is_empty() { "Built-in" } else { "Saved" })));
        }
        let builtin_advs: Vec<(String, Adv)> = builtin.into_iter().map(|(n, _, adv)| (format!("b:{n}"), adv)).collect();

        let num = |v: &[(f64, &str, Option<&str>)]| -> Vec<(f64, Opt)> {
            v.iter().map(|(x, l, d)| (*x, d.map_or(Opt::new(*l), |d| Opt::new(*l).desc(d)))).collect()
        };
        let s = |v: &[(&str, &str, Option<&str>)]| -> Vec<(String, Opt)> {
            v.iter().map(|(x, l, d)| (x.to_string(), d.map_or(Opt::new(*l), |d| Opt::new(*l).desc(d)))).collect()
        };
        let u = |v: &[(u32, &str, Option<&str>)]| -> Vec<(u32, Opt)> {
            v.iter().map(|(x, l, d)| (*x, d.map_or(Opt::new(*l), |d| Opt::new(*l).desc(d)))).collect()
        };

        let rc_items = vec![
            ("vbr".to_string(), Opt::new("VBR").desc("Target bitrate with capped peaks. Best for size limits")),
            ("cbr".to_string(), Opt::new("CBR").desc("Flat bitrate. Predictable, less efficient")),
            ("cq".to_string(), Opt::new("Constant quality").desc("Size varies").disabled_if(size_mode, "Not with a size limit")),
            ("qp".to_string(), Opt::new("Constant QP").desc("Fixed quantizer per frame type").disabled_if(size_mode, "Not with a size limit")),
        ];
        let profile_items: Vec<(String, Opt)> = match self.codec {
            Codec::H264 => s(&[("high", "High", Some("Recommended")), ("main", "Main", None), ("baseline", "Baseline", Some("Old devices"))]),
            Codec::Hevc => s(&[("main", "Main", Some("8-bit")), ("main10", "Main 10", Some("10-bit"))]),
            Codec::Av1 => s(&[("main", "Main", Some("8 or 10-bit"))]),
        };
        let depth_items = vec![
            (8u32, Opt::new("8-bit").desc("yuv420p · plays everywhere")),
            (10u32, Opt::new("10-bit").desc("p010 · less banding").disabled_if(h264, "Not supported by H.264 NVENC")),
        ];
        let src_hdr = self.info.as_ref().is_some_and(|i| i.hdr);
        let cpu_note = a.crop != "src" || (a.hdr == "tonemap" && src_hdr) || a.sharpen > 0.0 || a.range != "auto";

        let grid = |children: Vec<Div>| div().grid().grid_cols(2).gap(px(12.)).children(children);

        let mut body = div()
            .child(
                div()
                    .mt(px(12.))
                    .flex()
                    .gap(px(8.))
                    .map(|d| {
                        if self.naming_preset {
                            d.child(div().flex_1().child(text_box(&self.preset_input)))
                        } else {
                            d.child(div().flex_1().min_w(px(0.)).child(self.dd("preset", preset_items, current, cx, move |this, v: String| {
                                if let Some((_, adv)) = builtin_advs.iter().find(|(k, _)| *k == v) {
                                    this.settings.adv = keep_clip_options(adv.clone(), &this.settings.adv);
                                } else if let Some(p) = this.settings.presets.iter().find(|p| format!("u:{}", p.name) == v) {
                                    let adv = p.adv.clone();
                                    this.apply_adv(adv);
                                }
                            })))
                            .child(self.button("save-preset", None, "Save preset", false, cx, |this, w, cx| {
                                this.naming_preset = true;
                                this.preset_input.update(cx, |s, cx| {
                                    s.set_value("", w, cx);
                                    s.focus(w, cx);
                                });
                            }))
                        }
                    }),
            );

        let audio_only = self.mode == Mode::Audio;
        if !matches!(self.mode, Mode::Lossless | Mode::Audio) {
            body = body
                .child(sub_header("Rate control"))
                .child(grid(vec![
                    self.dd_field("Mode", "a-rc", rc_items, a.rc.clone(), cx, |t, v| t.settings.adv.rc = v),
                    self.dd_field("Peak bitrate", "a-peak", num(&[(2.0, "2× target", Some("Recommended. Busy moments get more")), (1.5, "Target +50%", None), (1.15, "Target +15%", Some("Steady")), (1.0, "Same as target", None)]), a.peak, cx, |t, v| t.settings.adv.peak = v),
                    self.dd_field("Multipass", "a-mp", s(&[("disabled", "Off", Some("Fastest, least accurate")), ("qres", "Quarter res", Some("First pass at ¼ resolution")), ("fullres", "Full res", Some("Best bitrate distribution"))]), a.multipass.clone(), cx, |t, v| t.settings.adv.multipass = v),
                    self.dd_field("Lookahead", "a-la", u(&[(0, "Off", None), (8, "8 frames", None), (20, "20 frames", Some("Recommended")), (32, "32 frames", Some("Slower, better scene cuts"))]), a.lookahead, cx, |t, v| t.settings.adv.lookahead = v),
                ]))
                .child(sub_header("Encoder"))
                .child(grid(vec![
                    self.dd_field("Preset", "a-preset", s(&[("p1", "P1 · Fastest", Some("Fastest, lowest quality")), ("p2", "P2 · Faster", None), ("p3", "P3 · Fast", None), ("p4", "P4 · Medium", Some("NVENC default")), ("p5", "P5 · Slow", None), ("p6", "P6 · Slower", None), ("p7", "P7 · Slowest", Some("Recommended. Best quality"))]), a.preset.clone(), cx, |t, v| t.settings.adv.preset = v),
                    self.dd_field("Tune", "a-tune", {
                        let mut v = s(&[("hq", "Best", Some("Ultra high quality on HEVC and AV1")), ("hq_std", "High quality", Some("Twice as fast on HEVC and AV1")), ("ll", "Low latency", Some("For streaming")), ("ull", "Ultra-low latency", None)]);
                        v.push(("lossless".to_string(), Opt::new("Lossless").desc("Huge files").disabled_if(size_mode, "Ignores the size limit")));
                        v
                    }, a.tune.clone(), cx, |t, v| t.settings.adv.tune = v),
                    self.dd_field("Profile", "a-prof", profile_items, export::profile_for(self.codec.id(), &a.profile).to_string(), cx, |t, v| {
                        // Main is the usual one for HEVC and AV1. It shouldn't become the choice for H.264.
                        let usual = v == "main" && t.codec != Codec::H264;
                        t.settings.adv.profile = if usual { "high".into() } else { v };
                    }),
                    self.dd_field("Bit depth", "a-depth", depth_items, a.depth, cx, |t, v| t.settings.adv.depth = v),
                    self.dd_field("B-frames", "a-bf", u(&[(0, "None", None), (1, "1", None), (2, "2", None), (3, "3", None), (4, "4", Some("Recommended"))]), a.bframes, cx, |t, v| t.settings.adv.bframes = v),
                    self.dd_field("B-frame refs", "a-bref", s(&[("middle", "Middle", Some("Recommended")), ("each", "Each", None), ("disabled", "Off", None)]), a.bref.clone(), cx, |t, v| t.settings.adv.bref = v),
                    self.dd_field("Keyframe every", "a-gop", num(&[(1.0, "1 second", None), (2.0, "2 seconds", Some("Quicker seeking")), (5.0, "5 seconds", Some("Recommended")), (10.0, "10 seconds", None)]), a.gop_sec, cx, |t, v| t.settings.adv.gop_sec = v),
                    self.dd_field("Ref frames", "a-refs", s(&[("auto", "Auto", None), ("2", "2", None), ("4", "4", None), ("6", "6", None)]), a.refs.clone(), cx, |t, v| t.settings.adv.refs = v),
                ]))
                .child(div().h(px(6.)))
                .child(self.toggle_row("a-saq", "Spatial AQ", Some("Smooths skies and walls, but blurs the action at small sizes"), a.spatial_aq, cx, |t, v| t.settings.adv.spatial_aq = v))
                .when(a.spatial_aq, |d| {
                    d.child(
                        div()
                            .flex()
                            .justify_between()
                            .child(field_label("AQ strength"))
                            .child(div().text_size(tx(13.5)).child(a.aq_strength.to_string())),
                    )
                    .child(self.slider("aq", (a.aq_strength.saturating_sub(1)) as f32 / 14.0, Drag::AqStrength, cx))
                })
                .child(self.toggle_row("a-taq", "Temporal AQ", Some("Sharper static HUD and UI elements"), a.temporal_aq, cx, |t, v| t.settings.adv.temporal_aq = v))
                .child(self.toggle_row("a-wp", "Weighted prediction", Some("Helps with fades and flashes. Turns off B-frames"), a.weighted_pred, cx, |t, v| t.settings.adv.weighted_pred = v))
                .child(sub_header("Picture"))
                .child(grid(vec![
                    self.dd_field("Scaling", "a-scale", s(&[("lanczos", "Lanczos", Some("Sharpest")), ("bicubic", "Bicubic", None), ("bilinear", "Bilinear", None), ("nearest", "Nearest", Some("Pixel art"))]), a.scale.clone(), cx, |t, v| t.settings.adv.scale = v),
                    self.dd_field("Shape", "a-crop", {
                        let mut v = s(&[("src", "Original", None), ("916", "9:16 upright", Some("The middle, for phones")), ("11", "1:1 square", None), ("43", "4:3", None), ("219", "21:9", Some("Ultrawide"))]);
                        if let Some(l) = &a.layout {
                            v.insert(0, ("hud".into(), Opt::new(l.name.clone()).desc("HUD layout")));
                        }
                        v
                    }, if a.layout.is_some() { "hud".into() } else { a.crop.clone() }, cx, |t, v| if v != "hud" { t.pick_shape(&v) }),
                    self.dd_field("HDR", "a-hdr", vec![
                        ("keep".to_string(), Opt::new("Keep source").desc(if src_hdr { "Source is HDR" } else { "Source is SDR" })),
                        ("tonemap".to_string(), Opt::new("Tone map to SDR").desc("Hable, for HDR captures").disabled_if(!src_hdr, "Source is already SDR")),
                    ], a.hdr.clone(), cx, |t, v| t.settings.adv.hdr = v),
                    self.dd_field("Color range", "a-range", s(&[("auto", "Auto", None), ("tv", "Limited", Some("16–235, standard")), ("pc", "Full", Some("0–255"))]), a.range.clone(), cx, |t, v| t.settings.adv.range = v),
                    self.dd_field("Frame timing", "a-vsync", s(&[("cfr", "Constant", Some("Smooth playback everywhere")), ("vfr", "Variable", Some("Keep source timestamps"))]), a.vsync.clone(), cx, |t, v| t.settings.adv.vsync = v),
                    self.dd_field("Sharpen", "a-sharp", num(&[(0.0, "Off", None), (0.3, "Light", None), (0.6, "Medium", None), (1.0, "Strong", None)]), a.sharpen, cx, |t, v| t.settings.adv.sharpen = v),
                ]))
                .when(cpu_note, |d| d.child(div().mt(px(8.)).child(note("info", text3(), "Crop, tone mapping, sharpening and range changes run on the CPU, so this export will be slower"))));
        }

        body = body.child(sub_header("Audio"));
        if tracks.is_empty() {
            body = body.child(note("info", text3(), "This video has no sound"));
        } else {
            let mixes = a.mixes(&a.picked_tracks(tracks.len()));
            let lossless = self.mode == Mode::Lossless;
            // Copied as it is, there's nothing to choose about it.
            let copied = a.acodec == "copy" && !audio_only && !lossless && !mixes;
            let silent = a.acodec == "none" && !audio_only;
            body = body
                .when(lossless, |d| d.child(note("info", text3(), "Kept as recorded, unless you mix the tracks, change a volume or even out the loudness")))
                .when(copied, |d| d.child(note("info", text3(), "Copied as recorded: volume and loudness don't change it")).child(div().h(px(10.))))
                .when(!lossless, |d| d.child(grid({
                    let mut v = vec![
                        self.dd_field("Codec", "a-ac", vec![
                            ("aac".to_string(), Opt::new("AAC").desc("Plays everywhere")),
                            ("libopus".to_string(), Opt::new("Opus").desc("Better at low bitrates")),
                            ("copy".to_string(), Opt::new("Copy source").disabled_if(mixes, "Not while the tracks are mixed")),
                            ("none".to_string(), Opt::new("No audio")),
                        ], a.acodec.clone(), cx, |t, v| t.settings.adv.acodec = v),
                        self.dd_field("Bitrate", "a-ab", [96u32, 128, 160, 192, 256, 320].iter().map(|b| (*b, if *b == 128 { Opt::new(format!("{b} kbps")).desc("Recommended") } else { Opt::new(format!("{b} kbps")) })).collect(), a.abitrate, cx, |t, v| t.settings.adv.abitrate = v),
                        self.dd_field("Channels", "a-ch", s(&[("2", "Stereo", None), ("1", "Mono", None), ("src", "Source", None)]), a.channels.clone(), cx, |t, v| t.settings.adv.channels = v),
                        self.dd_field("Sample rate", "a-sr", u(&[(48000, "48 kHz", None), (44100, "44.1 kHz", None)]), a.sample_rate, cx, |t, v| t.settings.adv.sample_rate = v),
                    ];
                    // The format picks the codec, and WAV and FLAC have no bitrate to choose.
                    if audio_only {
                        v.remove(0);
                        if matches!(a.audio_format.as_str(), "wav" | "flac") {
                            v.remove(0);
                        }
                    } else if copied || silent {
                        v.truncate(1);
                    }
                    v
                })))
                .child(div().h(px(6.)))
                .when(!copied && !silent, |d| {
                    d.child(self.toggle_row("a-loud", "Even out the loudness", Some("To −14 LUFS (EBU R128), so clips are about equally loud"), a.loudnorm, cx, |t, v| t.settings.adv.loudnorm = v))
                });
        }

        body = body
            .child(sub_header("Output"))
            .when(!audio_only, |d| d.child(self.toggle_row("a-fast", "Fast start", Some("Starts playing before the file has fully loaded"), a.faststart, cx, |t, v| t.settings.adv.faststart = v)))
            .child(self.toggle_row("a-meta", "Keep metadata", Some("Title, recording date, encoder tags"), a.keep_meta, cx, |t, v| t.settings.adv.keep_meta = v))
            .when(!audio_only && self.mode != Mode::Lossless, |d| d.child(self.toggle_row("a-hw", "Decode on the graphics card", Some("Faster. Only changes the export, not playback"), a.hwdec, cx, |t, v| t.settings.adv.hwdec = v)));

        if self.settings.show_command {
            let cmd = export::preview(&self.build_request(cx));
            body = body
                .child(sub_header("FFmpeg"))
                .child(div().flex().flex_col().gap(px(6.)).child(field_label("Extra arguments")).child(text_box(&self.extra_input)))
                .child(
                    div()
                        .mt(px(12.))
                        .mb(px(6.))
                        .flex()
                        .justify_between()
                        .child(field_label("Command"))
                        .child(
                            div()
                                .id("copy-cmd")
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .text_size(tx(13.))
                                .text_color(text())
                                .cursor_pointer()
                                .child(icon("copy", 15., text()))
                                .child(if self.cmd_copied.is_some() { "Copied" } else { "Copy" })
                                .on_click(cx.listener(|this, _, _, cx| this.copy_command(cx))),
                        ),
                )
                .child(command_block(&cmd));
        }

        body.child(
            div().mt(px(8.)).flex().justify_end().child(
                div()
                    .id("adv-reset")
                    .text_size(tx(13.))
                    .text_color(text())
                    .cursor_pointer()
                    .child("Reset to defaults")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.apply_adv(Adv::default());
                        this.changed(cx);
                    })),
            ),
        )
    }
}

/// Built-in presets are about encoding: they leave the picked tracks and extra arguments alone.
fn keep_clip_options(preset: Adv, cur: &Adv) -> Adv {
    Adv { extra: cur.extra.clone(), tracks: cur.tracks.clone(), mix: cur.mix, vols: cur.vols.clone(), audio_format: cur.audio_format.clone(), ..preset }
}

fn adv_eq_ignoring_extra(a: &Adv, b: &Adv) -> bool {
    Adv { extra: String::new(), ..a.clone() } == Adv { extra: String::new(), ..b.clone() }
}

/// Number of options in the Advanced section that differ from the defaults (the audio tracks and
/// the audio-only format have their own sections).
fn adv_diff(a: &Adv, d: &Adv) -> usize {
    let (va, vd) = (serde_json::to_value(a).unwrap_or_default(), serde_json::to_value(d).unwrap_or_default());
    match (va.as_object(), vd.as_object()) {
        (Some(x), Some(y)) => x.iter().filter(|(k, v)| !matches!(k.as_str(), "tracks" | "mix" | "vols" | "audioFormat") && y.get(*k) != Some(*v)).count(),
        _ => 0,
    }
}

/// Monospace command with flags and quoted values highlighted.
fn command_block(cmd: &str) -> AnyElement {
    let mut lines: Vec<Vec<(String, gpui::Hsla)>> = vec![vec![]];
    let breaks = ["-i", "-vf", "-c:v", "-rc", "-multipass", "-filter_complex", "-map", "-c:a", "-movflags", "-map_metadata", "-ss"];
    let mut in_quote = false;
    let mut word = String::new();
    let mut tokens = Vec::new();
    for ch in cmd.chars() {
        if ch == '"' {
            in_quote = !in_quote;
        }
        if ch == ' ' && !in_quote {
            tokens.push(std::mem::take(&mut word));
        } else {
            word.push(ch);
        }
    }
    tokens.push(word);
    for (i, t) in tokens.into_iter().enumerate() {
        if i > 0 && breaks.contains(&t.as_str()) {
            lines.push(vec![]);
        }
        let is_flag = t.strip_prefix('-').and_then(|f| f.chars().next()).is_some_and(|c| !c.is_ascii_digit());
        let color = if i == 0 || t.starts_with('"') {
            text()
        } else if is_flag {
            rgba_white(0xb8)
        } else {
            text2()
        };
        lines.last_mut().unwrap().push((t, color));
    }
    div()
        .p(px(10.))
        .rounded(px(10.))
        .bg(code_bg())
        .border_1()
        .border_color(line())
        .font_family("Cascadia Mono")
        .text_size(tx(12.))
        .line_height(tx(18.))
        .flex()
        .flex_col()
        .min_w(px(0.))
        // Never wider than the panel, whatever wrapping can't fix.
        .overflow_hidden()
        .children(lines.into_iter().enumerate().map(|(li, words)| {
            div()
                .flex()
                .flex_wrap()
                .min_w(px(0.))
                .gap_x(px(6.))
                .when(li > 0, |d| d.pl(px(12.)))
                // A path has no spaces to wrap at: let a long word shrink to the line, so it breaks
                // inside itself instead of running out of the panel.
                .children(words.into_iter().map(|(w, c)| div().min_w(px(0.)).max_w_full().text_color(c).child(SharedString::from(w))))
        }))
        .into_any_element()
}
