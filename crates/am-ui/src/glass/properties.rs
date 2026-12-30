//! The Properties window of a song: its cover, its names and its lyrics.
//!
//! For a song of the account's library they are its tags on Apple's server:
//! they are read when the window opens and written back by Save, so every
//! device sees them (see `track_sync`). For a file of this computer they are
//! written in the library here. The tags the window does not show keep the
//! value they have.

use crate::lang::{fill, tr};
use am_core::Track;
use rust_glass::prelude::*;
use rust_glass::widgets::dialog::modal;

use super::{form, GlassApp};
use crate::theme::spacing;
use crate::track_menu::{PropertiesData, TrackMenuMessage, TrackProps};
use crate::track_sync::{self, CloudState};
use crate::{App, Message};

const TABS: [&str; 3] = ["Details", "Listening", "Lyrics"];
const LYRICS: usize = 2;
const WIDTH: f32 = 660.0;
/// Width from which the cover stands beside the names.
const BESIDE: f32 = 460.0;

pub(super) struct PropertiesWindow {
    pub track: Track,
    data: Option<PropertiesData>,
    props: TrackProps,
    pub tab: usize,
    lyrics: LyricsForm,
    open: bool,
    /// Why the last press of Save was refused.
    error: Option<String>,
}

/// The lyrics being written. They start from the ones the song has, and are
/// the user's own only once they differ from Apple's.
#[derive(Default)]
struct LyricsForm {
    text: String,
    /// `None` until Apple Music has answered.
    apple: Option<String>,
}

impl LyricsForm {
    /// Takes Apple's lyrics, which are shown unless something is written.
    fn receive(&mut self, apple: String) {
        if self.text.trim().is_empty() {
            self.text.clone_from(&apple);
        }
        self.apple = Some(apple);
    }

    /// Whether the text is not Apple's. An empty one gives way to it.
    fn is_own(&self) -> bool {
        let text = self.text.trim();
        let apple = self.apple.as_deref().unwrap_or_default();
        !text.is_empty() && text != apple.trim()
    }

    /// Whether it takes the place of lyrics that Apple Music has.
    fn corrects_apple(&self) -> bool {
        self.is_own() && self.apple.as_ref().is_some_and(|text| !text.is_empty())
    }

    /// What is saved: nothing while the text is Apple's, which has its times.
    fn own(&self) -> String {
        if self.is_own() {
            self.text.clone()
        } else {
            String::new()
        }
    }
}

impl PropertiesWindow {
    pub fn new(track: Track) -> Self {
        Self {
            track,
            data: None,
            props: TrackProps::default(),
            tab: 0,
            lyrics: LyricsForm::default(),
            open: true,
            error: None,
        }
    }
}

impl GlassApp {
    /// Draws the window while it is open. True while it keeps the keyboard.
    pub(super) fn draw_properties(&mut self, ctx: &mut Context) -> bool {
        let Some(mut window) = self.properties.take() else {
            return false;
        };
        let shared = self.app.clone();
        let mut app = shared.lock();
        if window.data.is_none() {
            // One chosen for the window before this one.
            app.properties_picture = None;
            if let Some(data) = app
                .properties_loaded
                .take_if(|data| data.track.id == window.track.id)
            {
                window.props = data.props.clone();
                window.lyrics.text = data.props.lyrics.clone();
                window.data = Some(data);
            }
        } else if let Some((id, picture)) = app.properties_picture.take() {
            match picture {
                Ok(path) if id == window.track.id.0 => {
                    window.props.artwork_path = path;
                    window.props.artwork_reset = false;
                    window.error = None;
                }
                Err(error) if id == window.track.id.0 => window.error = Some(error),
                _ => {}
            }
        }
        if window.data.is_some() {
            let answer = app
                .properties_lyrics
                .take_if(|(id, _)| *id == window.track.id.0);
            if let Some((_, apple)) = answer {
                window.lyrics.receive(apple);
            }
        }
        let mut save = false;
        let mut open = window.open;
        let id = Id::new(("track-properties", window.track.id.0.clone()));
        let mut editing = false;
        let width = WIDTH.min(ctx.screen.width() - 24.0);
        // What is left once the title and the buttons have their place.
        let body = (ctx.screen.height() - 240.0).clamp(160.0, 520.0);
        modal(ctx, id, &mut open, width, |ui| {
            let tabs = 258.0_f32.min(ui.available_width() * 0.68);
            let title = ui.available_width() - form::GAP - tabs;
            form::columns(ui, "properties-head", &[title, tabs], |ui, column| {
                if column == 0 {
                    ui.space(4.0);
                    ui.subheading(tr("Properties"));
                } else {
                    ui.segmented(&mut window.tab, &TABS.map(tr));
                }
            });
            ui.space(spacing::SM);
            let Some(data) = window.data.clone() else {
                ui.secondary(tr("Reading the properties from your Apple library…"));
                return;
            };
            ScrollArea::new()
                .id("track-properties-body")
                .max_height(body)
                .show(ui, |ui| match window.tab {
                    0 => editing |= self.information(ui, &data, &mut window.props, &app),
                    LYRICS => editing |= lyrics(ui, &mut window.lyrics),
                    _ => editing |= listening(ui, &mut window.props),
                });
            ui.space(spacing::SM);
            match &window.error {
                Some(error) => ui.label(error),
                None if window.tab == LYRICS && window.lyrics.corrects_apple() => ui.caption(tr(
                    "The correction stays on this computer: other devices show the \
                     animated lyrics of Apple Music.",
                )),
                None => ui.caption(&sync_note(&data.cloud)),
            };
            ui.space(spacing::SM);
            ui.horizontal_right(|ui| {
                if ui.button(tr("Cancel")).clicked() {
                    window.open = false;
                }
                if ui
                    .add(Button::new(tr("Save")).icon(Icon::Check).prominent())
                    .clicked()
                {
                    // A refused value keeps the form open, so nothing typed
                    // is lost.
                    window.props.lyrics = window.lyrics.own();
                    match track_sync::check(&window.props, &data.cloud) {
                        Ok(()) => {
                            save = true;
                            window.open = false;
                        }
                        Err(error) => window.error = Some(error),
                    }
                }
            });
        });
        self.text_editing |= editing;
        drop(app);
        // Without data there is nothing to save: the button is not drawn.
        if let Some(data) = window.data.as_ref().filter(|_| save) {
            self.send(Message::TrackMenu(TrackMenuMessage::SaveProperties {
                track: Box::new(window.track.clone()),
                props: Box::new(window.props.clone()),
                cloud: data.cloud.clone(),
            }));
        }
        // The panel closes with its animation: it is kept until it is gone.
        let keep = window.open && open;
        if keep {
            self.properties = Some(window);
        }
        keep
    }

    /// The cover, the names, the stars and, put away, what is seldom needed.
    fn information(
        &mut self,
        ui: &mut Ui,
        data: &PropertiesData,
        props: &mut TrackProps,
        app: &App,
    ) -> bool {
        let mut focused = false;
        let mut text = |ui: &mut Ui, label: &str, value: &mut String| {
            focused |= form::field(ui, label, value, "").focused;
        };
        let beside = ui.available_width() >= BESIDE;
        let shares: &[f32] = if beside { &[1.0, 1.9] } else { &[1.0] };
        form::columns(ui, "properties-names", shares, |ui, column| {
            if column == 0 {
                self.cover_choice(ui, data, props, app);
            }
            if column == 1 || !beside {
                text(ui, tr("Title"), &mut props.title);
                text(ui, tr("Artist"), &mut props.artist);
                text(ui, tr("Album"), &mut props.album);
            }
        });
        ui.space(spacing::XS);
        let mut numbers = false;
        form::columns(
            ui,
            "properties-genre",
            &[2.4, 1.0, 1.0],
            |ui, column| match column {
                0 => text(ui, tr("Genre"), &mut props.genre),
                1 => numbers |= form::number(ui, tr("Year"), &mut props.year, 4).focused,
                _ => numbers |= form::number(ui, tr("Track"), &mut props.track_number, 4).focused,
            },
        );
        ui.space(spacing::XS);
        ui.horizontal(|ui| {
            ui.caption(tr("Your rating"));
            form::stars(ui, &mut props.rating);
        });
        ui.collapsing(tr("More Details"), |ui| {
            form::columns(
                ui,
                "properties-people",
                &[1.0, 1.0],
                |ui, column| match column {
                    0 => text(ui, tr("Album artist"), &mut props.album_artist),
                    _ => text(ui, tr("Composer"), &mut props.composer),
                },
            );
            ui.space(spacing::XS);
            form::columns(ui, "properties-place", &[1.0; 3], |ui, column| {
                let (label, value) = match column {
                    0 => (tr("Track count"), &mut props.track_total),
                    1 => (tr("Disc"), &mut props.disc_number),
                    _ => (tr("Disc count"), &mut props.disc_total),
                };
                numbers |= form::number(ui, label, value, 4).focused;
            });
            ui.space(spacing::XS);
            text(ui, tr("Comment"), &mut props.comment);
            ui.space(spacing::XS);
            ui.checkbox(
                &mut props.compilation,
                tr("The album is a compilation by various artists"),
            );
            ui.space(spacing::XS);
            ui.caption(&facts(data));
            if let Some(file) = &data.local {
                let missing = if file.file_exists {
                    ""
                } else {
                    tr(" (file not found)")
                };
                ui.caption(&format!("{}{missing}", file.path));
            }
        });
        focused | numbers
    }

    /// The cover as it will be, to be changed with a click.
    fn cover_choice(
        &mut self,
        ui: &mut Ui,
        data: &PropertiesData,
        props: &mut TrackProps,
        app: &App,
    ) {
        let chosen = local_artwork(&props.artwork_path);
        let image = self.large_artwork(chosen.as_ref().or(data.track.artwork.as_ref()));
        let side = ui.available_width().min(210.0);
        let area = ui.allocate(vec2(side, side));
        if form::cover(ui, area, image, app.dark) {
            let id = data.track.id.0.clone();
            self.send(Message::TrackMenu(TrackMenuMessage::ChoosePicture(id)));
        }
        if form::link(ui, tr("Paste from clipboard")) {
            let id = data.track.id.0.clone();
            self.send(Message::TrackMenu(TrackMenuMessage::PastePicture(id)));
        }
        let cloud = match &data.cloud {
            CloudState::Ready(tags) => Some(tags.as_ref()),
            _ => None,
        };
        // On the account a path is a picture still to be sent.
        let before = match cloud {
            Some(_) => "",
            None => data.props.artwork_path.as_str(),
        };
        if props.artwork_path != before {
            if form::link(ui, tr("Undo Cover")) {
                props.artwork_path = before.to_string();
            }
        } else if props.artwork_reset {
            ui.caption(tr("Apple Music’s one will come back."));
            if form::link(ui, tr("Cancel")) {
                props.artwork_reset = false;
            }
        } else if cloud.is_some_and(|tags| tags.has_custom_artwork() && tags.catalog_id.is_some())
            && form::link(ui, tr("Restore Original"))
        {
            props.artwork_reset = true;
        }
    }
}

/// How the song is heard: here, on the phone and on the other computers.
fn listening(ui: &mut Ui, props: &mut TrackProps) -> bool {
    let mut focused = false;
    let level = props.volume_adjust.round();
    let sign = if level > 0.0 { "+" } else { "" };
    ui.caption(&fill(
        "Volume of this song: {0}%",
        &[&format!("{sign}{level}")],
    ));
    let mut volume = level;
    let width = ui.available_width();
    let slider = Slider::new(&mut volume, -100.0..=100.0).width(width);
    if ui.add(slider).changed() {
        // The middle is easy to find again.
        props.volume_adjust = if volume.abs() < 6.0 {
            0.0
        } else {
            volume.round()
        };
    }
    ui.space(spacing::SM);
    ui.caption(tr("Equalizer"));
    let names = track_sync::EQUALIZERS.map(|entry| tr(entry.0));
    ComboBox::new(&mut props.equalizer, &names)
        .width(width.min(260.0))
        .show(ui);
    ui.space(spacing::SM);
    form::columns(ui, "properties-points", &[1.0, 1.0], |ui, column| {
        let (label, on, value) = match column {
            0 => (tr("Starts at"), &mut props.start_on, &mut props.start),
            _ => (tr("Ends at"), &mut props.stop_on, &mut props.stop),
        };
        focused |= form::field(ui, label, value, "0:00").focused;
        *on = !value.trim().is_empty();
    });
    ui.space(spacing::SM);
    ui.checkbox(&mut props.remember_position, tr("Resume where you left it"));
    ui.checkbox(&mut props.skip_when_shuffling, tr("Skip it when shuffling"));
    focused
}

/// Where the values go when they are saved.
fn sync_note(cloud: &CloudState) -> String {
    match cloud {
        CloudState::Ready(_) => tr("Changes reach all your devices.").into(),
        CloudState::ThisComputer => {
            tr("Changes stay on this computer. The file is not touched.").into()
        }
        CloudState::NotInLibrary => {
            tr("The song is not in your library: the changes stay on this computer.").into()
        }
        CloudState::Unavailable(error) => fill(
            "Apple library not reachable, the changes stay here: {0}",
            &[&error],
        ),
    }
}

/// Length, quality and plays in one line.
fn facts(data: &PropertiesData) -> String {
    let track = &data.track;
    let mut facts = Vec::new();
    if track.duration_ms.is_some() {
        facts.push(am_platform::format_duration(track.duration_ms));
    }
    if let Some(quality) = track.best_quality() {
        let codec = quality.codec.as_str().to_uppercase();
        let rate = f64::from(quality.sample_rate) / 1000.0;
        facts.push(match quality.bit_depth() {
            Some(bits) => format!("{codec} {bits} bit / {rate} kHz"),
            None => format!("{codec} {rate} kHz"),
        });
    }
    if let Some(file) = &data.local {
        facts.push(format!("{:.1} MB", file.size_bytes as f64 / 1_048_576.0));
    }
    let plays = match &data.cloud {
        CloudState::Ready(tags) => i64::from(tags.play_count).max(data.plays),
        _ => data.plays,
    };
    facts.push(match plays {
        1 => tr("1 play").into(),
        plays => fill("{0} plays", &[&plays]),
    });
    facts.join("  ·  ")
}

/// Builds the same `file:` artwork URL used by the local catalog. The existing
/// artwork loader reads this path; no new network or server endpoint is needed.
pub(super) fn local_artwork(path: &str) -> Option<am_core::Artwork> {
    let path = path.trim();
    if path.is_empty() || path == "file:" {
        return None;
    }
    let url_template = if path.starts_with("file:") {
        path.to_string()
    } else {
        format!("file:{path}")
    };
    Some(am_core::Artwork {
        url_template,
        width: None,
        height: None,
    })
}

fn lyrics(ui: &mut Ui, form: &mut LyricsForm) -> bool {
    let own = form.is_own();
    let has_apple = form.apple.as_ref().is_some_and(|text| !text.is_empty());
    ui.caption(match (own, has_apple) {
        (true, true) => {
            tr("You changed the Apple Music lyrics: with the same lines they stay in time.")
        }
        (true, false) => tr("Your lyrics: the timing of the lines is estimated."),
        (false, true) => tr("The Apple Music lyrics. Correct them here, one line per verse."),
        (false, false) if form.apple.is_none() => tr("Looking for the lyrics…"),
        (false, false) => tr("This song has no lyrics: you can write them."),
    });
    let width = ui.available_width();
    let ink = ui.surface.text_color();
    let response = ui.add(
        TextEdit::new(&mut form.text)
            .hint(tr("Write or paste the lyrics, one line per verse"))
            .rows(14)
            .flat(Corner::Radius(10.0), ink.alpha(0.08))
            .width(width),
    );
    if own && has_apple {
        if form::link(ui, tr("Restore the Apple Music Lyrics")) {
            form.text = form.apple.clone().unwrap_or_default();
        }
    } else if own && form::link(ui, tr("Clear Lyrics")) {
        form.text.clear();
    }
    response.focused
}

#[cfg(test)]
mod tests {
    use super::{local_artwork, LyricsForm};

    #[test]
    fn the_lyrics_start_from_the_ones_the_song_has() {
        let apple = "First line\nSecond line".to_string();
        let mut form = LyricsForm::default();
        form.receive(apple.clone());
        assert_eq!(form.text, apple);
        // Only looked at, they stay Apple's.
        assert_eq!(form.own(), "");
        form.text = "First line\nThird line".into();
        assert_eq!(form.own(), "First line\nThird line");
        assert!(form.corrects_apple());
        // An answer that comes late does not take away what is written.
        let mut form = LyricsForm {
            text: "Mio".into(),
            apple: None,
        };
        form.receive(apple);
        assert_eq!(form.own(), "Mio");
        form.text.clear();
        assert_eq!(form.own(), "");
    }

    #[test]
    fn local_artwork_uses_the_existing_file_url_convention() {
        let artwork = local_artwork("C:/covers/custom.png").expect("local artwork");
        assert_eq!(artwork.url_template, "file:C:/covers/custom.png");
        let already_prefixed = local_artwork("file:/covers/custom.png").expect("file URL");
        assert_eq!(already_prefixed.url_template, "file:/covers/custom.png");
        assert!(local_artwork("  ").is_none());
    }
}
