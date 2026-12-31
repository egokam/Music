//! The Settings page and the audio diagnostics behind it.

use super::welcome::LANGUAGES;
use crate::lang::{fill, tr};
use crate::update::{Status, UpdateMessage};
use am_audio::{Limitation, PathReport, Transport};
use am_config::{MixLength, PlayerStyle, Transition};
use am_core::AudioFormat;
use rust_glass::prelude::*;
use rust_glass::widgets::segmented::Segmented;
use rust_glass::widgets::toggle::Toggle;

use super::{form, GlassApp};
use crate::downloads::format_bytes;
use crate::local_editor::EditorMessage;
use crate::theme::{colors, spacing, typography};
use crate::{widgets, App, Appearance, Message, Screen};

/// Widest the rows get: beyond it a control is too far from its name.
pub(super) const PAGE: f32 = 760.0;
/// Least room for the words beside a control; with less it goes below them.
const WORDS: f32 = 210.0;
const CONTROL: f32 = 34.0;
const PAD: Vec2 = vec2(18.0, 13.0);

const FORMATS: [(AudioFormat, &str, &str); 4] = [
    (
        AudioFormat::Normal,
        "Normal",
        "AAC at 256 kbps: uses less data.",
    ),
    (
        AudioFormat::Lossless,
        "Lossless",
        "Without loss, up to 48 kHz: like a CD or better.",
    ),
    (
        AudioFormat::HiRes,
        "Hi-Res",
        "Without loss, up to 192 kHz: the best of every song.",
    ),
    (
        AudioFormat::Dolby,
        "Dolby",
        "The Dolby Atmos mix that Apple prepares for headphones.",
    ),
];
const STEPS: [f32; 4] = [0.01, 0.02, 0.05, 0.1];

/// Rows on one surface, under a name.
pub(super) fn group(ui: &mut Ui, title: &str, f: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    let (ink, soft) = (ui.surface.text_color(), ui.surface.secondary_color());
    if !title.is_empty() {
        let line = ui.allocate(vec2(width, 20.0));
        let at = line.min + vec2(PAD.x, 0.0);
        widgets::text(ui, at, title, 13.0, Weight::Semibold, soft);
        ui.space(spacing::XS);
    }
    let start = ui.next_pos();
    // As tall as it was in the last frame: the rows are only known after it.
    let id = ui.make_id(("group", title));
    let known: f32 = ui.ctx.get(id);
    ui.painter()
        .fill(rect(start.x, start.y, width, known), 18.0, ink.alpha(0.06));
    let inside = Rect {
        min: start,
        max: vec2(start.x + width, ui.max_rect.max.y),
    };
    let (_, used) = ui.in_rect_sized(("group", title), inside, |ui| {
        ui.spacing = 0.0;
        f(ui);
    });
    if (known - used.y).abs() > 0.5 {
        ui.ctx.set(id, used.y);
        ui.ctx.request_repaint();
    }
    ui.allocate(vec2(width, used.y));
    ui.space(spacing::XL);
}

/// A name, what it does and its control, `control` wide.
pub(super) fn row<R>(
    ui: &mut Ui,
    title: &str,
    text: &str,
    control: f32,
    f: impl FnOnce(&mut Ui, f32) -> R,
) -> R {
    let width = ui.available_width();
    let start = ui.next_pos();
    let room = width - PAD.x * 2.0;
    let below = room < control + WORDS;
    let control = control.min(room);
    let words = if below { room } else { room - control - 20.0 };
    let (ink, soft) = (ui.surface.text_color(), ui.surface.secondary_color());
    // Between two rows, not above the first.
    if start.y - ui.max_rect.min.y > 1.0 {
        let line = rect(start.x + PAD.x, start.y, room, 1.0);
        ui.painter().fill(line, 0.0, ink.alpha(0.08));
    }
    let name = TextStyle::new(15.5).weight(Weight::Medium).wrap(words);
    let name = ui.layout_text(title, &name);
    let text = ui.layout_text(text, &TextStyle::new(12.5).wrap(words));
    let tall = name.size.y
        + if text.size.x > 0.0 {
            text.size.y + 3.0
        } else {
            0.0
        };
    let height = if below {
        tall + 10.0 + CONTROL
    } else {
        tall.max(CONTROL)
    } + PAD.y * 2.0;
    let mut at = start + PAD;
    if !below {
        at.y = start.y + (height - tall) * 0.5;
    }
    ui.painter().text(at, &name, ink);
    if text.size.x > 0.0 {
        let at = at + vec2(0.0, name.size.y + 3.0);
        ui.painter().text(at, &text, soft);
    }
    let place = if below {
        vec2(start.x + PAD.x, start.y + height - PAD.y - CONTROL)
    } else {
        vec2(
            start.x + width - PAD.x - control,
            start.y + (height - CONTROL) * 0.5,
        )
    };
    let place = Rect::from_min_size(place, vec2(control, CONTROL));
    let out = ui.in_rect(("row", title), place, |ui| {
        let before = std::mem::replace(&mut ui.ctx.theme.control_height, CONTROL);
        let size = std::mem::replace(&mut ui.ctx.theme.body_size, 13.5);
        let out = f(ui, control);
        ui.ctx.theme.control_height = before;
        ui.ctx.theme.body_size = size;
        out
    });
    ui.allocate(vec2(width, height));
    out
}

/// A row with one of a few choices; returns the one just made.
pub(super) fn choice(
    ui: &mut Ui,
    title: &str,
    text: &str,
    on: usize,
    labels: &[&str],
) -> Option<usize> {
    let wide = labels.len() as f32 * 100.0;
    row(ui, title, text, wide, |ui, width| {
        let mut selected = on;
        let control = Segmented::new(&mut selected, labels).width(width);
        ui.add(control);
        (selected != on).then_some(selected)
    })
}

pub(super) fn switch(ui: &mut Ui, title: &str, text: &str, on: bool) -> bool {
    row(ui, title, text, 60.0, |ui, _| {
        let mut value = on;
        ui.add(Toggle::new(&mut value)).changed()
    })
}

pub(super) fn button(ui: &mut Ui, title: &str, text: &str, label: &str) -> bool {
    row(ui, title, text, 130.0, |ui, width| {
        ui.add(Button::new(label).width(width)).clicked()
    })
}

/// One of the outputs, lit when it is the one in use.
fn output(ui: &mut Ui, key: &str, name: &str, text: &str, on: bool) -> bool {
    let width = ui.available_width();
    let area = ui.allocate(vec2(width, 52.0));
    let id = ui.make_id(("output", key));
    let response = ui.interact(id, area, Sense::Click);
    ui.ctx.focusable(id);
    ui.ctx.access_label(id, name);
    let (ink, soft) = (ui.surface.text_color(), ui.surface.secondary_color());
    if response.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        ui.painter().fill(area.shrink(4.0), 12.0, ink.alpha(0.05));
    }
    let middle = area.center().y;
    let left = area.min.x + PAD.x;
    ui.painter()
        .icon(vec2(left + 10.0, middle), 18.0, Icon::Speaker, soft);
    let room = width - PAD.x * 2.0 - 70.0;
    let name = widgets::fitted(name, room, 14.5);
    let weight = if on {
        Weight::Semibold
    } else {
        Weight::Regular
    };
    let top = if text.is_empty() { 9.0 } else { 17.0 };
    widgets::text(
        ui,
        vec2(left + 34.0, middle - top),
        &name,
        14.5,
        weight,
        ink,
    );
    if !text.is_empty() {
        let at = vec2(left + 34.0, middle + 3.0);
        widgets::text(ui, at, text, 12.0, Weight::Regular, soft);
    }
    if on {
        let sign = vec2(area.max.x - PAD.x - 9.0, middle);
        ui.painter().icon(sign, 18.0, Icon::Check, ink);
    }
    ui.focus_ring(id, area, Corner::Radius(12.0));
    response.clicked()
}

/// Whether the song of now arrives as it is, and if not why, from what the engine
/// measured.
fn verdict(path: &PathReport, transport: Transport) -> (&'static str, String) {
    let source = path.source.filter(|_| path.caps.is_some());
    let Some(source) = source.filter(|_| transport == Transport::Playing) else {
        let text = tr("You see here whether the song arrives intact, while it plays.");
        return (tr("Waiting for a song"), text.to_string());
    };
    if path.is_bit_perfect() {
        let rate = f64::from(source.sample_rate) / 1000.0;
        let text = if source.is_lossless() {
            let bits = source.bit_depth().unwrap_or(32);
            fill(
                "{0} bit, {1} kHz: every sample reaches the device as it is.",
                &[&bits, &rate],
            )
        } else {
            tr(
                "Nothing changes it on the way, but this song is compressed. For the \
                 original samples choose Lossless or Hi-Res as Song Format.",
            )
            .to_string()
        };
        return (tr("Intact"), text);
    }
    let has = |limitation| path.limitations.contains(&limitation);
    let text = if has(Limitation::DeviceBusy) {
        tr("Another app is using the device: close it, then pause and play again.")
    } else if has(Limitation::ExclusiveForbidden) {
        tr(
            "Windows doesn't let apps use this device alone. In its properties, under \
             Advanced, allow exclusive control.",
        )
    } else if has(Limitation::FormatUnsupported) {
        tr("This device doesn't support the format of the song, so the system converts it.")
    } else if has(Limitation::BitDepth) {
        tr("The song has more bits than this device can receive.")
    } else if has(Limitation::Resample) {
        tr("This song was already converted when it was opened. The next one won't be.")
    } else if has(Limitation::Volume) {
        tr("Bring the volume of the app to 100%: any other changes the samples.")
    } else {
        tr("The device can't be used alone, so the system mixes the sound.")
    };
    (tr("Not intact"), text.to_string())
}

/// Draws `f` in a column that is never too wide.
pub(super) fn page(ui: &mut Ui, f: impl FnOnce(&mut Ui)) {
    let width = ui.available_width().min(PAGE);
    ui.vertical(width, f);
}

impl GlassApp {
    pub(super) fn draw_settings(&mut self, ui: &mut Ui, app: &App) {
        widgets::page_title(ui, tr("Settings"), None, app.dark);
        page(ui, |ui| {
            let config = app.services.config.lock().clone();
            self.look_settings(ui, app, &config);
            self.playback_settings(ui, &config);
            self.sound_settings(ui, &config, app.services.engine.held());
            self.output_settings(ui, app, &config);
            self.local_settings(ui, app);
            self.storage_settings(ui, app);
            group(ui, tr("Info"), |ui| {
                row(ui, tr("Version"), "", 130.0, |ui, width| {
                    let soft = ui.surface.secondary_color();
                    let text = env!("CARGO_PKG_VERSION");
                    let layout = ui.layout_text(text, &TextStyle::new(14.0));
                    let place = ui.next_pos();
                    let at = place + vec2(width - layout.size.x, (CONTROL - layout.size.y) * 0.5);
                    ui.painter().text(at, &layout, soft);
                });
                self.update_setting(ui, app);
                let text = [
                    tr(
                        "Space: play and pause. N and P: next and previous song. + and −: \
                     volume. Arrows: back and forward 5 seconds.",
                    ),
                    tr(
                        "M: mute. S: shuffle. R: repeat. Ctrl+F: search. The media keys \
                         of keyboards and headphones work too.",
                    ),
                ];
                let text = text.join("\n");
                row(ui, tr("Keyboard Shortcuts"), &text, 0.0, |_, _| ());
                let text = tr("What the audio engine is doing, in real time.");
                if button(ui, tr("Audio Diagnostics"), text, tr("Open")) {
                    self.send(Message::Navigate(Screen::Diagnostics));
                }
                let text = tr("The app’s log, useful if something goes wrong.");
                if button(ui, tr("Log File"), text, tr("Open Folder")) {
                    self.send(Message::OpenLogs);
                }
            });
        });
    }

    /// What is known about newer versions, and a button to ask or install.
    fn update_setting(&mut self, ui: &mut Ui, app: &App) {
        let (text, label, message) = match &app.updater.status {
            Status::Available(release) => (
                fill("Version {0} is available.", &[&release.version]),
                if release.installs_itself() {
                    tr("Install Now")
                } else {
                    tr("Download")
                },
                Some(UpdateMessage::Install),
            ),
            Status::Downloading(_, percent) => (
                fill("Downloading the update… {0}%", &[percent]),
                tr("Cancel"),
                Some(UpdateMessage::Cancel),
            ),
            other => {
                let text = match other {
                    Status::Checking => tr("Checking…").to_string(),
                    Status::Latest => tr("You have the latest version.").to_string(),
                    Status::Failed(error) if !error.is_empty() => error.clone(),
                    _ => tr("Look for a new version of the app.").to_string(),
                };
                let check = UpdateMessage::Check { asked: true };
                (text, tr("Check"), Some(check))
            }
        };
        if button(ui, tr("Updates"), &text, label) {
            if let Some(message) = message {
                self.send(Message::Update(message));
            }
        }
    }

    fn look_settings(&mut self, ui: &mut Ui, app: &App, config: &am_config::Config) {
        group(ui, tr("Appearance"), |ui| {
            let mut looks = vec![Appearance::Light, Appearance::Dark];
            let mut labels = vec![tr("Light"), tr("Dark")];
            // Only Windows tells which one it uses.
            if cfg!(windows) {
                looks.push(Appearance::System);
                labels.push(tr("Auto"));
            }
            let on = looks.iter().position(|look| *look == app.appearance());
            let text = tr("Auto follows Windows.");
            if let Some(index) = choice(ui, tr("Theme"), text, on.unwrap_or(0), &labels) {
                self.send(Message::SetAppearance(looks[index]));
            }
            self.size_setting(ui, config);
            let styles = [PlayerStyle::Classic, PlayerStyle::Immersive];
            let on = usize::from(config.ui.player_style == PlayerStyle::Immersive);
            let text = tr("It opens from the cover in the bar below.");
            let labels = [tr("Classic"), tr("Immersive")];
            if let Some(index) = choice(ui, tr("Large Player"), text, on, &labels) {
                self.send(Message::SetPlayerStyle(styles[index]));
            }
            self.font_settings(ui, config);
            self.language_setting(ui, config);
        });
    }

    /// The size of everything, in the same steps as Windows.
    fn size_setting(&mut self, ui: &mut Ui, config: &am_config::Config) {
        const WIDTH: f32 = 110.0;
        const STEPS: [u8; 9] = [80, 90, 100, 110, 125, 150, 175, 200, 225];
        let names = STEPS.map(|step| format!("{step}%"));
        let names = names.each_ref().map(String::as_str);
        let away = |step: u8| (f32::from(step) / 100.0 - config.ui.scale).abs();
        let on = (0..STEPS.len()).min_by(|a, b| away(STEPS[*a]).total_cmp(&away(STEPS[*b])));
        let mut selected = on.unwrap_or(2);
        let text = tr("Makes text, buttons and covers larger or smaller.");
        let changed = row(ui, tr("App Size"), text, WIDTH, |ui, width| {
            ComboBox::new(&mut selected, &names).width(width).show(ui)
        });
        if changed {
            self.send(Message::SetScale(f32::from(STEPS[selected]) / 100.0));
        }
    }

    /// The fonts of the text and of the emoji: the usual one, those of the computer
    /// and one from a file.
    fn font_settings(&mut self, ui: &mut Ui, config: &am_config::Config) {
        const WIDTH: f32 = 190.0;
        let families = |found: &[String], chosen: &Option<String>| {
            // A long list wouldn't fit in the window; the one in use is always there.
            let mut families: Vec<String> = found.iter().take(12).cloned().collect();
            if let Some(chosen) = chosen.as_ref().filter(|name| found.contains(name)) {
                if !families.contains(chosen) {
                    families.push(chosen.clone());
                }
            }
            families
        };
        let text = tr("The text of the whole app.");
        let found = families(&self.fonts.families, &config.ui.font);
        match font_choice(
            ui,
            tr("Font"),
            text,
            "San Francisco",
            &found,
            &config.ui.font,
        ) {
            Some(FontChoice::Family(family)) => self.send(Message::SetFont(family)),
            Some(FontChoice::File) => self.send(Message::PickFont { emoji: false }),
            None => {}
        }
        let text = tr(
            "Auto uses Apple's if this computer has them, also as AppleColorEmoji.ttf \
             among your downloads, otherwise those of the system.",
        );
        let found = families(&self.fonts.emoji, &config.ui.emoji);
        match font_choice(ui, tr("Emoji"), text, tr("Auto"), &found, &config.ui.emoji) {
            Some(FontChoice::Family(family)) => self.send(Message::SetEmoji(family)),
            Some(FontChoice::File) => self.send(Message::PickFont { emoji: true }),
            None => {}
        }

        enum FontChoice {
            Family(Option<String>),
            File,
        }

        fn font_choice(
            ui: &mut Ui,
            title: &str,
            text: &str,
            usual: &str,
            families: &[String],
            chosen: &Option<String>,
        ) -> Option<FontChoice> {
            let mut names = vec![usual];
            names.extend(families.iter().map(String::as_str));
            names.push(tr("Choose a File…"));
            let on = families
                .iter()
                .position(|family| Some(family) == chosen.as_ref());
            let mut selected = on.map_or(0, |on| on + 1);
            let changed = row(ui, title, text, WIDTH, |ui, width| {
                ComboBox::new(&mut selected, &names).width(width).show(ui)
            });
            changed.then(|| match selected {
                0 => FontChoice::Family(None),
                index => families.get(index - 1).map_or(FontChoice::File, |family| {
                    FontChoice::Family(Some(family.clone()))
                }),
            })
        }
    }

    /// The languages of the sign-in screen.
    fn language_setting(&mut self, ui: &mut Ui, config: &am_config::Config) {
        const WIDTH: f32 = 190.0;
        let names: Vec<&str> = LANGUAGES.iter().map(|language| language.name).collect();
        let tag = config
            .ui
            .language
            .as_deref()
            .unwrap_or(crate::lang::DEFAULT);
        let on = LANGUAGES.iter().position(|language| language.tag == tag);
        let mut selected = on.unwrap_or(0);
        let text = tr("It applies to the app and, where Apple Music offers it, to its titles too.");
        let changed = row(ui, tr("Language"), text, WIDTH, |ui, width| {
            ComboBox::new(&mut selected, &names).width(width).show(ui)
        });
        if changed {
            self.send(Message::SetLanguage(LANGUAGES[selected].tag.into()));
        }
    }

    fn playback_settings(&mut self, ui: &mut Ui, config: &am_config::Config) {
        group(ui, tr("Playback"), |ui| {
            let format = config.apple_music.format;
            let on = FORMATS.iter().position(|entry| entry.0 == format);
            let on = on.unwrap_or(0);
            let labels = FORMATS.map(|entry| tr(entry.1));
            let text = fill(
                "{0} If a song doesn't have it, it plays in the best one available. It \
                 applies right away; songs already downloaded keep their format.",
                &[&tr(FORMATS[on].2)],
            );
            if let Some(index) = choice(ui, tr("Song Format"), &text, on, &labels) {
                self.send(Message::SetFormat(FORMATS[index].0));
            }
            let transitions = [Transition::None, Transition::Fade, Transition::AutoMix];
            let chosen = config.audio.transition;
            let on = transitions.iter().position(|entry| *entry == chosen);
            let on = on.unwrap_or(0);
            let text = match chosen {
                Transition::None => tr("Songs follow one another with no transition."),
                Transition::Fade => {
                    tr("With the fade, a song fades out while the next one starts.")
                }
                Transition::AutoMix => tr(
                    "AutoMix finds the right spots in both songs and blends them like a \
                     DJ, with bass swaps, filters, loops and reverb, matching tempo and \
                     key. Albums played in order stay as they are.",
                ),
            };
            let labels = [tr("None|transition"), tr("Fade"), "AutoMix"];
            if let Some(index) = choice(ui, tr("Transition Between Songs"), text, on, &labels) {
                self.send(Message::SetTransition(transitions[index]));
            }
            match chosen {
                Transition::None => {}
                Transition::Fade => self.fade_length(ui, config.audio.fade_secs),
                Transition::AutoMix => self.mix_length(ui, config.audio.mix_length),
            }
            let text = tr("When the queue ends, it goes on with songs that resemble it.");
            if switch(ui, tr("Similar Songs"), text, config.audio.autoplay) {
                self.send(Message::ToggleAutoplay);
            }
            let text = tr("At startup you find the queue and the song from before.");
            if switch(
                ui,
                tr("Resume Where You Left Off"),
                text,
                config.audio.resume_last_queue,
            ) {
                self.send(Message::ToggleResume);
            }
            let text = tr(
                "Makes timed lyric lines fill word by word when the lyrics have no word timing.",
            );
            if switch(
                ui,
                tr("Line-Synced Karaoke Wave"),
                text,
                config.ui.line_synced_karaoke,
            ) {
                self.send(Message::ToggleLineSyncedKaraoke);
            }
            let text =
                tr("Keeps the song in memory, so moving back and forth doesn’t download it again.");
            let on = config.apple_music.cache_track_in_ram;
            if switch(ui, tr("Slow Connection"), text, on) {
                self.send(Message::ToggleSlowNetwork);
            }
        });
    }

    /// How long two songs overlap.
    fn fade_length(&mut self, ui: &mut Ui, seconds: f32) {
        const VALUE: f32 = 52.0;
        let (least, most) = am_config::AudioConfig::FADES;
        let text = tr(
            "How long the two songs play together. It applies when a song ends by itself, \
             not when you skip it.",
        );
        row(ui, tr("Fade Length"), text, 240.0, |ui, width| {
            let mut value = seconds;
            let start = ui.next_pos();
            let place = rect(start.x, start.y, width - VALUE, CONTROL);
            let moved = ui.in_rect("fade", place, |ui| {
                let slider = Slider::new(&mut value, least..=most).width(width - VALUE);
                ui.add(slider).changed()
            });
            let value = value.round();
            if moved && value != seconds {
                self.send(Message::SetFade(value));
            }
            let ink = ui.surface.text_color();
            let layout = ui.layout_text(&format!("{value:.0} s"), &TextStyle::new(14.0));
            let at = vec2(
                start.x + width - layout.size.x,
                start.y + (CONTROL - layout.size.y) * 0.5,
            );
            ui.painter().text(at, &layout, ink);
        });
    }

    /// How long the passages of AutoMix are.
    fn mix_length(&mut self, ui: &mut Ui, chosen: MixLength) {
        let lengths = [MixLength::Short, MixLength::Medium, MixLength::Long];
        let on = lengths.iter().position(|length| *length == chosen);
        let text = match chosen {
            MixLength::Short => tr("About 10 seconds: a quick change to the next song."),
            MixLength::Medium => tr("About 20 seconds: time to hear both songs well."),
            MixLength::Long => tr("About 30 seconds: the two songs stay together longer."),
        };
        let labels = [tr("Short"), tr("Medium"), tr("Long")];
        let on = on.unwrap_or_default();
        if let Some(index) = choice(ui, tr("Mix Length"), text, on, &labels) {
            self.send(Message::SetMixLength(lengths[index]));
        }
    }

    fn output_settings(&mut self, ui: &mut Ui, app: &App, config: &am_config::Config) {
        group(ui, tr("Audio Output"), |ui| {
            let chosen = config.audio.device.as_deref();
            let standard = app.devices.iter().find(|device| device.is_default);
            let name = standard.map_or("", |device| device.name.as_str());
            ui.space(6.0);
            if output(ui, "", tr("System Default"), name, chosen.is_none()) {
                self.send(Message::SelectDevice(None));
            }
            for device in &app.devices {
                let on = chosen == Some(device.key.as_str());
                if output(ui, &device.key, &device.name, "", on) {
                    self.send(Message::SelectDevice(Some(device.key.clone())));
                }
            }
            ui.space(6.0);
            let direct = app.is_direct();
            let text = tr(
                "The sound card receives the exact samples of the song, at its own rate. \
                 Equalizer, effects, even volume and transitions are skipped, the volume of \
                 the system may not count and the other apps are silent while music plays.",
            );
            if switch(ui, "Bit-perfect", text, direct) {
                self.send(Message::ToggleBitPerfect);
            }
            if direct {
                let (title, text) = verdict(app.path(), app.transport);
                row(ui, title, &text, 0.0, |_, _| ());
            }
            let step = config.audio.volume_step;
            let on = (0..STEPS.len())
                .min_by(|a, b| {
                    let far = |index: &usize| (STEPS[*index] - step).abs();
                    far(a).total_cmp(&far(b))
                })
                .unwrap_or(0);
            let text = tr("How much it changes with the wheel and with the + and − keys.");
            if let Some(index) = choice(ui, tr("Volume Step"), text, on, &["1%", "2%", "5%", "10%"])
            {
                self.send(Message::SetVolumeStep(STEPS[index]));
            }
        });
    }

    fn local_settings(&mut self, ui: &mut Ui, app: &App) {
        group(ui, tr("Music on This PC"), |ui| {
            if cfg!(windows) {
                let text = tr("Adds the songs it contains to the library.");
                if button(ui, tr("Music Folders"), text, tr("Add")) {
                    self.send(Message::PickFolder);
                }
            } else {
                let mut folder = app.folder_input.clone();
                let text = tr("Type the path and press Enter.");
                let field = row(ui, tr("Music Folders"), text, 320.0, |ui, width| {
                    ui.add(TextEdit::new(&mut folder).hint(tr("Path")).width(width))
                });
                self.text_editing |= field.focused;
                if field.changed() {
                    self.send(Message::FolderChanged(folder));
                }
                if field.focused && ui.ctx.input.take_key(rust_glass::input::Key::Enter) {
                    self.send(Message::ImportFolder);
                }
            }
            let folders = &app.library.local_folders;
            if !folders.is_empty() {
                let text = folders.join("\n");
                if button(ui, tr("Look for New Songs"), &text, tr("Search")) {
                    self.send(Message::RescanFolders);
                }
            }
            let text = tr("The choice already made when you add a song.");
            let on = usize::from(app.add_only_here);
            let labels = [tr("Everywhere"), tr("Only Here")];
            if let Some(index) = choice(ui, tr("Added Songs"), text, on, &labels) {
                let only_here = EditorMessage::OnlyHere(index == 1);
                self.send(Message::Editor(only_here));
            }
        });
    }

    fn storage_settings(&mut self, ui: &mut Ui, app: &App) {
        #[cfg(windows)]
        group(ui, tr("Apple Music links"), |ui| {
            let (text, label) = if crate::link_handler::chosen() {
                (tr("Apple Music links open in this app."), tr("Change"))
            } else {
                (
                    tr(
                        "Choose “Apple Music Rust” on the Windows page that opens: links \
                         from other programs will come here instead of the original app.",
                    ),
                    tr("Choose"),
                )
            };
            if button(ui, tr("Open links in this app"), text, label) {
                if let Err(error) = crate::link_handler::ask() {
                    tracing::warn!(%error, "links not registered");
                    ui.ctx.toast(None, tr("Windows didn’t accept the request."));
                }
            }
        });
        group(ui, tr("Storage and Data"), |ui| {
            let covers = app.storage.map(|storage| storage.covers);
            let text = match covers {
                Some(size) => fill(
                    "{0} on disk. They are downloaded again when needed.",
                    &[&format_bytes(size)],
                ),
                None => tr("Measuring the space…").to_string(),
            };
            if button(ui, tr("Saved Covers"), &text, tr("Empty")) && covers.is_some() {
                self.send(Message::ClearCovers);
            }
            let records = app.download_records();
            let size = records.iter().map(|record| record.size_bytes).sum();
            let text = match records.len() {
                0 => tr("No songs downloaded.").to_string(),
                1 => fill("1 song, {0}.", &[&format_bytes(size)]),
                many => fill("{1} songs, {0}.", &[&format_bytes(size), &many]),
            };
            if button(ui, tr("Downloaded Songs"), &text, tr("Open")) {
                self.send(Message::Navigate(Screen::Downloaded));
            }
            let text = tr("The plays counted on this PC.");
            if button(ui, tr("History"), text, tr("Clear")) {
                self.confirm = Some(super::Confirm::ClearHistory);
            }
        });
    }

    pub(super) fn draw_diagnostics(&mut self, ui: &mut Ui, app: &App) {
        widgets::page_title(
            ui,
            tr("Audio Diagnostics"),
            Some(tr("Details updated by the playback engine.")),
            app.dark,
        );
        if form::link(ui, tr("Back to Settings")) {
            self.send(Message::Back);
        }
        ui.space(spacing::MD);
        ui.card(|ui| {
            ui.strong(tr("Audio Path"));
            ui.label(&format!("{:#?}", app.path));
            if let Some(stats) = &app.stats {
                ui.separator();
                ui.strong(tr("Live Statistics"));
                ui.label(&format!("{stats:#?}"));
            }
        });
    }
}

/// A figure over its name, in a row of equal ones.
pub(super) fn figures(ui: &mut Ui, values: &[(String, &str)]) {
    let width = ui.available_width();
    let columns = if width < 480.0 { 2 } else { values.len() };
    let gap = 12.0;
    let each = (width - gap * (columns as f32 - 1.0)) / columns as f32;
    let (ink, soft) = (
        colors::label(ui.ctx.theme.dark),
        ui.surface.secondary_color(),
    );
    for line in values.chunks(columns) {
        let area = ui.allocate(vec2(width, 84.0));
        for (index, (value, name)) in line.iter().enumerate() {
            let x = area.min.x + index as f32 * (each + gap);
            let tile = rect(x, area.min.y, each, area.height());
            ui.painter().fill(tile, 18.0, ink.alpha(0.06));
            let at = tile.min + vec2(16.0, 14.0);
            widgets::text(ui, at, value, typography::SUBTITLE + 2.0, Weight::Bold, ink);
            let at = tile.min + vec2(16.0, 52.0);
            widgets::text(ui, at, name, 13.0, Weight::Regular, soft);
        }
    }
}
