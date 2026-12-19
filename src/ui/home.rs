//! The start screen: the latest recording up front, the rest below, one click away.

use std::path::Path;

use gpui::{div, img, prelude::*, AnyElement, Context, Div, ObjectFit, Window};

use super::{
    app::{Clipdat, GAP, TITLEBAR_H},
    still::Still,
    theme::*,
    widgets::*,
};
use crate::{backend::media::Recording, fmt};

const CARDS_GAP: f32 = 14.;

impl Clipdat {

/// A recording's title and time. Made at most once a minute ("5 min ago" moves on), not with
/// every frame of every hover.
fn label(&self, r: &Recording) -> fmt::Label {
    let mut all = self.labels.borrow_mut();
    if let Some((_, l)) = all.get(&r.path).filter(|(at, _)| at.elapsed() < std::time::Duration::from_secs(60)) {
        return l.clone();
    }
    let l = fmt::recording(&r.path, Some(r.modified));
    all.insert(r.path.clone(), (std::time::Instant::now(), l.clone()));
    l
}

/// A still from the recording, with its length in the corner. It fades in when it's ready.
fn still(&self, key: (&'static str, usize), r: &Recording, radius: f32, big: bool, window: &mut Window, cx: &mut Context<Self>) -> Div {
    // A card shows the small copy, if there is one.
    let file = if big { r.poster.as_ref() } else { r.card.as_ref().or(r.poster.as_ref()) };
    let pic = file.and_then(|p| {
        let source = Still::poster(p, big, window);
        let pic = Still::at(&source, window, cx);
        self.stills.borrow_mut().insert(source);
        pic
    });
    let there = pic.is_some() as u8 as f32;
    // Per place on the screen, which is the same frame after frame: a key made of the path
    // would be written out again for every card in every frame.
    let e = self.glide_light(key, there, there, 260);
    div()
        .relative()
        .rounded(px(radius))
        .bg(well())
        .flex()
        .items_center()
        .justify_center()
        .when(e < 1., |d| d.child(icon("film", 34., text3().opacity(1. - e)).absolute()))
        .when_some(pic, |d, p| d.child(img(p).size_full().rounded(px(radius)).object_fit(ObjectFit::Cover).opacity(e)))
        .when(r.duration > 0.0, |d| {
            d.child(
                div()
                    .absolute()
                    .right(px(9.))
                    .bottom(px(9.))
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(9.))
                    .bg(tag_bg())
                    .text_size(tx(13.))
                    .font_features(tnum())
                    .child(fmt::short(r.duration)),
            )
        })
}

    pub fn home(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        let (w, h) = (un(size.width), un(size.height));
        let leaving = self.path.is_some();
        // Comes up a little as it appears. On the way to a video it only fades.
        let rise = if leaving { 0. } else { 16. * (1. - self.home_e) };
        // Occluded, or the click that opens a recording would also pause it.
        div()
            .id("home")
            .absolute()
            .inset_0()
            .occlude()
            // Occluded, the window's own drop target underneath never sees a drop here.
            .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                this.dropping = false;
                let list = paths.paths().iter().map(|p| p.to_string_lossy().into_owned()).collect();
                this.open_queue(list, window, cx);
            }))
            .bg(win())
            .opacity(self.home_e)
            .child(match {
                // Of the picked game. If the list has none of it anymore, everything shows.
                let of_game: Vec<&Recording> = self.recents.iter().filter(|r| !self.game.is_empty() && self.label(r).title == self.game).collect();
                if of_game.is_empty() { self.recents.iter().collect() } else { of_game }
            }
            .split_first()
            {
            None => self.nothing_yet(cx).into_any_element(),
            Some((latest, rest)) => {
                // Tall enough to enjoy, short enough to show that there is more below.
                let hero = (h - TITLEBAR_H - 250.).clamp(270., 500.);
                let cols = ((w - 2. * GAP) / 300.).floor().clamp(2., 6.) as u16;
                // Those out of sight keep their place, but nothing is drawn there.
                // The first is always drawn, as the measure for the others.
                let first = self.probe("card").map(|b| (un(b.origin.y), un(b.size.height)));
                let seen = move |i: usize| {
                    let Some((top, tall)) = first else { return true };
                    let y = top + (i / cols as usize) as f32 * (tall + CARDS_GAP);
                    i == 0 || (y < h + tall && y > -2. * tall)
                };
                let tall = first.map_or(0., |f| f.1);
                let list = div()
                    .px(px(GAP))
                    .pb(px(GAP))
                    .child(self.latest(latest, hero, w < 1000., window, cx))
                    .child(self.filter_row(w >= 900., cx))
                    .child(
                        div().grid().grid_cols(cols).gap(px(CARDS_GAP)).children(
                            rest.iter().enumerate().map(|(i, r)| if seen(i) { self.card(i, r, window, cx) } else { div().h(px(tall)).into_any_element() }),
                        ),
                    );
                self.scroller("recents", div().id("recents").absolute().top(px(TITLEBAR_H + rise)).bottom_0().left_0().right_0(), list).into_any_element()
            }
        })
        // What was clicked is opening already: no second click while this fades.
        .when(leaving, |d| d.child(div().absolute().inset_0().occlude()))
    }

    fn open_recent(&mut self, path: &str, clip: Option<f64>, window: &mut Window, cx: &mut Context<Self>) {
        // The one the mouse rests on is loaded already, so it's there.
        if self.primed.as_ref().is_some_and(|p| p.path() == path) {
            return self.open_recent_now(path.to_string(), clip, window, cx);
        }
        // A look at the disk, away from the interface: it may be a slow drive.
        let path = path.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let there = cx.background_executor().spawn({
                let p = path.clone();
                async move { Path::new(&p).is_file() }
            });
            let there = there.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if there {
                    this.open_recent_now(path, clip, window, cx);
                } else {
                    this.toast("That recording isn't there anymore", true);
                    this.recents_seen = None;
                    this.load_recents(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_recent_now(&mut self, path: String, clip: Option<f64>, window: &mut Window, cx: &mut Context<Self>) {
        match clip {
            Some(secs) => self.open_and_clip(path, secs, window, cx),
            None => self.open_file(path, window, cx),
        }
    }

    fn latest(&self, r: &Recording, height: f32, narrow: bool, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let l = self.label(r);
        let mut facts = vec![l.when];
        if r.duration > 0.0 {
            facts.push(if r.duration < 90.0 { format!("{:.0} s", r.duration) } else { format!("{:.0} min", r.duration / 60.0) });
        }
        if r.tracks > 0 {
            facts.push(format!("{} audio track{}", r.tracks, if r.tracks == 1 { "" } else { "s" }));
        }
        let last = if self.hero_secs >= 60.0 { "1 min".to_string() } else { format!("{} s", self.hero_secs) };
        let (p1, p2, p3) = (r.path.clone(), r.path.clone(), r.path.clone());
        let hovered = r.path.clone();
        let secs = self.hero_secs;
        div()
            .id("hero")
            .on_hover(cx.listener(move |this, on: &bool, _, cx| this.prime(&hovered, *on, cx)))
            .relative()
            .h(px(height))
            .p(px(12.))
            .flex()
            .children(panel_face(20.))
            .child(
                self.still(("latest-still", 0), r, 14., true, window, cx)
                    .id("latest")
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, w, cx| this.open_recent(&p1, None, w, cx))),
            )
            .child(
                div()
                    .relative()
                    .w(px(if narrow { 290. } else { 360. }))
                    .flex_none()
                    .pl(px(26.))
                    .pr(px(12.))
                    .pt(px(12.))
                    .pb(px(6.))
                    .flex()
                    .flex_col()
                    // Short, the title stays and what's around it gives way.
                    .when(height >= 330., |d| d.child(div().text_color(text2()).child("Latest recording")))
                    .child(div().flex_none().when(height >= 330., |d| d.mt(px(6.))).mb(px(5.)).text_size(tx(25.)).line_height(tx(32.)).overflow_hidden().line_clamp(if height >= 330. { 2 } else { 1 }).child(l.title))
                    .child(div().text_color(text2()).when(height < 330., |d| d.whitespace_nowrap().overflow_hidden().text_ellipsis()).child(facts.join(" · ")))
                    .child(div().flex_1())
                    .when(height >= 330., |d| d.child(div().mb(px(10.)).text_color(text2()).child("Clip the end of it")))
                    .child(self.seg(
                        "hero-secs",
                        self.hero_secs,
                        vec![(15.0, "15 s".into(), false), (30.0, "30 s".into(), false), (60.0, "1 min".into(), false)],
                        true,
                        cx,
                        |this, v| this.hero_secs = v,
                    ))
                    .child(
                        self.button("hero-clip", Some("scissors"), format!("Clip last {last}"), true, cx, move |this, w, cx| this.open_recent(&p2, Some(secs), w, cx))
                            .mt(px(10.))
                            .w_full()
                            .h(px(44.)),
                    )
                    .child(
                        self.button("hero-open", Some("play"), "Open whole recording", false, cx, move |this, w, cx| this.open_recent(&p3, None, w, cx))
                            .mt(px(8.))
                            .w_full()
                            .h(px(44.)),
                    ),
            )
            .into_any_element()
    }

    fn filter_row(&self, show_dir: bool, cx: &mut Context<Self>) -> Div {
        // The games in the list. Names that aren't a recorder's would each be a filter for one video.
        let mut games: Vec<(String, usize)> = Vec::new();
        for l in self.recents.iter().map(|r| self.label(r)).filter(|l| l.known) {
            match games.iter_mut().find(|(g, _)| *g == l.title) {
                Some((_, n)) => *n += 1,
                None => games.push((l.title, 1)),
            }
        }
        games.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        games.truncate(4);
        let mut opts = vec![(0usize, "All".into(), false)];
        opts.extend(games.iter().enumerate().map(|(i, (g, _))| (i + 1, g.clone().into(), false)));
        let current = games.iter().position(|(g, _)| *g == self.game).map_or(0, |i| i + 1);
        let dir = self.settings.recordings_folder().to_string_lossy().into_owned();
        div()
            .my(px(16.))
            .flex()
            .items_center()
            .gap(px(14.))
            .when(games.len() > 1, |d| {
                d.child(self.seg("game", current, opts, false, cx, move |this, i| {
                    this.game = i.checked_sub(1).and_then(|i| games.get(i)).map(|(g, _)| g.clone()).unwrap_or_default();
                }))
            })
            .child(div().flex_1())
            .when(show_dir, |d| d.child(div().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis().text_color(text2()).child(dir)))
            .child(self.button("rec-dir", Some("folder"), "Change folder", false, cx, |this, w, cx| this.choose_recordings_dir(w, cx)))
    }

    fn card(&self, i: usize, r: &Recording, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let l = self.label(r);
        let (path, hovered) = (r.path.clone(), r.path.clone());
        let h = self.hover(&("rec", i).into());
        div()
            .id(("rec", i))
            .active(|s| s.opacity(0.8))
            .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                this.glides.borrow_mut().set_hover(("rec", i).into(), *on);
                this.prime(&hovered, *on, cx);
                cx.notify();
            }))
            .relative()
            .min_w(px(0.))
            .p(px(8.))
            .cursor_pointer()
            .children(btn_face(20., h))
            .when(i == 0, |d| d.child(self.probe_box("card")))
            .child(
                div()
                    .relative()
                    .child(self.still(("card-still", i), r, 13., window.viewport_size().width > px(2600.), window, cx).w_full().h(px(160.)))
                    .child(div().px(px(6.)).pt(px(10.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(l.title))
                    .child(div().px(px(6.)).pt(px(1.)).pb(px(4.)).text_size(tx(13.5)).text_color(text2()).child(l.when)),
            )
            .on_click(cx.listener(move |this, _, w, cx| this.open_recent(&path, None, w, cx)))
            .into_any_element()
    }

    fn nothing_yet(&self, cx: &mut Context<Self>) -> Div {
        let folder = self.settings.recordings_folder();
        // As of the last look at it (`load_recents`).
        let gone = self.recents_seen.as_ref().is_some_and(|(d, s)| *d == folder && s.iter().any(|(p, at)| *p == folder && at.is_none()));
        let dir = folder.to_string_lossy().into_owned();
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .child(icon("film", 46., text3()))
            .child(div().mt(px(8.)).text_size(tx(22.)).child(if self.recents_loading { "Looking for recordings…" } else if gone { "Folder not found" } else { "Drop a video here" }))
            .when(!self.recents_loading, |d| {
                d.child(div().text_color(text2()).child(if gone {
                    format!("{dir} was moved or deleted, or its drive isn't connected")
                } else {
                    format!("There are no videos in {dir}")
                })).child(
                    div().mt(px(12.)).child(self.button("rec-dir", Some("folder"), "Choose your recordings folder", false, cx, |this, w, cx| this.choose_recordings_dir(w, cx))),
                )
            })
    }
}
