use crate::{
    m,
    riff::{self, Media, ReadAt},
};
use alloc::{string::String, sync::Arc, vec::Vec};
use audiod::playback::{self, Channels, Playback, Wrote};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::filesystem::File,
    sys,
};
use oscar_file_chooser::client::{Picked, Picker};
use oscar_intl::{Intl, Msg};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{
    Event, Id, Ui, UiOptions,
    widgets::{Button, Column, Image, Label, Row},
};
use oscar_ui_native::{WindowBackend, preferences};

mod browser;
pub(super) type Window = Ui<WindowBackend>;
pub(super) fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(5))
}
impl ReadAt for File {
    fn read(&mut self, at: u64, buf: &mut [u8]) -> Option<()> {
        self.read_exact_at(at, buf, soon()).ok()
    }
}
/// Service at most one packet or PCM write so input can run between decoder calls.
fn queue_aac(
    track: &mut crate::mp4::Audio,
    file: &mut File,
    sink: &mut Playback<Channels>,
    now: u64,
) -> Option<u64> {
    if now < track.due {
        return Some(track.due);
    }
    use crate::mp4::AudioStep;
    let mut pcm = [0; 3840];
    let due = match track.next(file, &mut pcm)? {
        AudioStep::End => u64::MAX,
        AudioStep::Decode => now,
        AudioStep::Frames(n) => match sink.write(&pcm[..n * 4]).ok()? {
            Wrote::Queued(queued) => {
                track.advance(n);
                now + u64::from(queued.saturating_sub(1440)) * 1_000_000_000 / 48000
            }
            Wrote::Full(_) | Wrote::Dropped(_) => sys::after_ms(20),
        },
    };
    track.due = due;
    Some(due)
}

struct Player {
    status: Id<Label>,
    image: Id<Image>,
    photo: Id<crate::photo::Photo>,
    zoom_in: Id<Button>,
    zoom_out: Id<Button>,
    play: Id<Button>,
    media: Option<(File, Media)>,
    audio: Option<Playback<Channels>>,
    cursor: u64,
    next: u64,
    video_due: u64,
    paused_at: u64,
}
impl Player {
    fn clear_photo(&self, ui: &mut Window) {
        let _ = ui.backend().set_pinch_zoom(false);
        ui.update(self.photo, |photo, _| photo.clear());
        ui.set_visible(self.photo, false);
        ui.set_visible(self.zoom_in, false);
        ui.set_visible(self.zoom_out, false);
    }
    fn load(&mut self, ui: &mut Window, mut file: File) -> Result<(), Msg> {
        self.clear_photo(ui);
        self.media = None;
        self.next = u64::MAX;
        ui.update(self.image, |i, _| i.set_picture(None));
        ui.set_visible(self.play, false);
        ui.set_visible(self.image, false);
        let size = file.info(soon()).map_err(|_| m::open_failed())?.size;
        let media = riff::open(&mut file, size)
            .or_else(|| crate::mp4::Movie::open(&mut file, size).map(Media::Mp4))
            .or_else(|| crate::mp3::Mp3::open(&mut file, size).map(Media::Mp3));
        if let Some(mut media) = media {
            match &mut media {
                Media::Wave(_) | Media::Mp3(_) if self.audio.is_none() => return Err(m::no_sound()),
                Media::Wave(_) | Media::Mp3(_) => self.cursor = 0,
                Media::Mp4(movie) => {
                    let now = sys::clock();
                    self.video_due = now.saturating_add(movie.delay_ns);
                    if let Some(track) = &mut movie.audio {
                        track.due = now.saturating_add(track.delay_ns);
                    }
                    ui.set_visible(self.image, true);
                    if movie.has_sound && (movie.audio.is_none() || self.audio.is_none()) {
                        ui.update(self.status, |l, _| l.set_message(m::no_movie_sound()));
                    }
                }
                Media::Movie(movie) => {
                    self.video_due = sys::clock();
                    self.cursor = movie.data.start;
                    ui.set_visible(self.image, true);
                }
            }
            self.media = Some((file, media));
            self.next = sys::clock();
            ui.set_visible(self.play, true);
            ui.update(self.play, |b, _| b.set_message(m::pause()));
        } else {
            if size > oscar_image::MAX_FILE as u64 {
                return Err(m::unsupported());
            }
            let bytes = file
                .read_to_end(oscar_image::MAX_FILE, soon())
                .map_err(|_| m::open_failed())?;
            let picture = oscar_image::decode(&bytes, 1920, 1080).ok_or_else(m::unsupported)?;
            let loaded = ui.update(self.photo, |photo, _| photo.load(picture));
            if !matches!(loaded, Some(Some(()))) {
                return Err(m::open_failed());
            }
            ui.set_visible(self.photo, true);
            ui.set_visible(self.zoom_in, true);
            ui.set_visible(self.zoom_out, true);
            let _ = ui.backend().set_pinch_zoom(true);
        }
        Ok(())
    }
    fn picture(&self, ui: &mut Window, data: &[u8]) -> Result<(), Msg> {
        let picture = oscar_image::decode(data, 1920, 1080).ok_or_else(m::unsupported)?;
        ui.update(self.image, |i, _| i.set_picture(Some(Arc::new(picture))));
        ui.set_visible(self.image, true);
        Ok(())
    }
    fn pause(&mut self, ui: &mut Window) {
        self.paused_at = sys::clock();
        self.next = u64::MAX;
        ui.update(self.play, |b, _| b.set_message(m::play()));
    }
    fn tick(&mut self, ui: &mut Window) -> Result<(), Msg> {
        let Some((file, media)) = &mut self.media else {
            return Ok(());
        };
        match media {
            Media::Wave(_) | Media::Mp3(_) => {
                let mut pcm = [0; 3840];
                let frames = match media {
                    Media::Wave(wave) => wave.pcm(file, self.cursor, &mut pcm),
                    Media::Mp3(track) => track.pcm(file, &mut pcm),
                    Media::Movie(_) | Media::Mp4(_) => unreachable!(),
                }
                .ok_or_else(m::open_failed)?;
                if frames == 0 {
                    self.cursor = 0;
                    if let Media::Mp3(track) = media {
                        track.rewind();
                    }
                    self.pause(ui);
                    return Ok(());
                }
                match self
                    .audio
                    .as_mut()
                    .ok_or_else(m::no_sound)?
                    .write(&pcm[..frames * 4])
                    .map_err(|_| m::no_sound())?
                {
                    Wrote::Queued(queued) => {
                        if let Media::Mp3(track) = media {
                            track.advance(frames);
                        } else {
                            self.cursor += frames as u64;
                        }
                        self.next = sys::clock()
                            + u64::from(queued.saturating_sub(1440)) * 1_000_000_000 / 48000;
                    }
                    Wrote::Full(_) | Wrote::Dropped(_) => self.next = sys::after_ms(20),
                }
            }
            Media::Mp4(movie) => {
                use crate::mp4::Step;
                let now = sys::clock();
                let mut audio_due = u64::MAX;
                if let (Some(track), Some(sink)) = (&mut movie.audio, &mut self.audio) {
                    if let Some(due) = queue_aac(track, file, sink, now) {
                        audio_due = due;
                    } else {
                        movie.audio = None;
                        ui.update(self.status, |l, _| l.set_message(m::no_movie_sound()));
                    }
                }
                if now >= self.video_due {
                    match movie.step(file).ok_or_else(m::unsupported)? {
                        Step::Decode => (),
                        Step::Frame(frame, interval) => {
                            ui.update(self.image, |i, _| i.set_picture(Some(Arc::new(frame))));
                            self.video_due = self.video_due.saturating_add(interval);
                        }
                        Step::End => self.video_due = u64::MAX,
                    }
                }
                self.next = self.video_due.min(audio_due);
                if self.next == u64::MAX {
                    movie.rewind().ok_or_else(m::unsupported)?;
                    let now = sys::clock();
                    self.video_due = now.saturating_add(movie.delay_ns);
                    if let Some(track) = &mut movie.audio {
                        track.due = now.saturating_add(track.delay_ns);
                    }
                    self.pause(ui);
                }
            }
            Media::Movie(movie) => {
                let now = sys::clock();
                let mut audio_due = u64::MAX;
                if let (Some(track), Some(sink)) = (&mut movie.audio, &mut self.audio) {
                    if now >= track.due {
                        let mut pcm = [0; 3840];
                        let n = track
                            .next(file, movie.data.end, &mut pcm)
                            .ok_or_else(m::unsupported)?;
                        track.due = if n == 0 {
                            u64::MAX
                        } else {
                            match sink.write(&pcm[..n * 4]).map_err(|_| m::no_sound())? {
                                Wrote::Queued(queued) => {
                                    track.advance(n);
                                    sys::clock()
                                        + u64::from(queued.saturating_sub(1440)) * 1_000_000_000
                                            / 48000
                                }
                                Wrote::Full(_) | Wrote::Dropped(_) => sys::after_ms(20),
                            }
                        };
                    }
                    audio_due = track.due;
                }
                if now < self.video_due {
                    self.next = audio_due.min(self.video_due);
                    return Ok(());
                }
                let Some(frame) = movie
                    .frame(file, &mut self.cursor)
                    .map_err(|_| m::unsupported())?
                else {
                    if audio_due != u64::MAX {
                        self.next = audio_due;
                        return Ok(());
                    }
                    self.cursor = movie.data.start;
                    if let Some(track) = &mut movie.audio {
                        track.rewind(movie.data.start);
                    }
                    self.pause(ui);
                    return Ok(());
                };
                let size = (frame.end - frame.start) as usize;
                if size > oscar_image::MAX_FILE {
                    return Err(m::unsupported());
                }
                let mut bytes = Vec::new();
                bytes
                    .try_reserve_exact(size)
                    .map_err(|_| m::open_failed())?;
                bytes.resize(size, 0);
                file.read_exact_at(frame.start, &mut bytes, soon())
                    .map_err(|_| m::open_failed())?;
                self.video_due = (self.video_due + movie.interval_ns).max(sys::clock());
                self.next = self.video_due.min(audio_due);
                self.picture(ui, &bytes)?;
            }
        }
        Ok(())
    }
}

pub fn run(handle: Handle, files_app: bool) -> i32 {
    let b = Bootstrap::read(handle).expect("application bootstrap");
    let _ = sys::close(handle);
    let Some(channel) = b.handle("window") else {
        return 1;
    };
    let tags = preferences(&b);
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    let title = intl.format(&if files_app { m::files() } else { m::media() });
    let mut text = TextSystem::new(4 << 20);
    let _ = register_fonts(&mut text, &b);
    let Ok(backend) = WindowBackend::open(channel, 640, 480, &title) else {
        return 1;
    };
    let Ok(mut ui) = Ui::open(
        backend,
        UiOptions {
            width: 640,
            height: 480,
            scale: 1,
            text,
            intl,
        },
    ) else {
        return 1;
    };
    let root = ui.root();
    let page = ui.add(root, Column::new().gap(4).padding(6));
    ui.set_flex(page, 1);
    let mut browser = files_app.then(|| browser::Browser::new(&mut ui, page, &b));
    let viewer = ui.add(page, Column::new().gap(4));
    ui.set_flex(viewer, 1);
    ui.set_visible(viewer, !files_app);
    let bar = ui.add(viewer, Row::new().gap(4));
    let open = ui.add(
        bar,
        Button::new(if files_app { m::back() } else { m::open() }),
    );
    let play = ui.add(bar, Button::new(m::play()));
    let zoom_out = ui.add(bar, Button::new(m::zoom_out()));
    let zoom_in = ui.add(bar, Button::new(m::zoom_in()));
    let photo = ui.add(viewer, crate::photo::Photo::default());
    ui.set_flex(photo, 1);
    ui.set_visible(photo, false);
    ui.set_visible(zoom_out, false);
    ui.set_visible(zoom_in, false);
    let status = ui.add(viewer, Label::plain(""));
    let image = ui.add(viewer, Image::new(m::picture()));
    ui.set_flex(image, 1);
    ui.set_visible(image, false);
    ui.set_visible(play, false);
    let mut player = Player {
        status,
        image,
        photo,
        zoom_in,
        zoom_out,
        play,
        media: None,
        audio: playback::from_bootstrap(&b),
        cursor: 0,
        next: u64::MAX,
        video_due: 0,
        paused_at: 0,
    };
    let mut picker = Picker::from_bootstrap(&b);
    let source = picker
        .as_ref()
        .and_then(|p| ui.backend_mut().watch(p.handle()).ok());
    if !files_app && source.is_none() {
        ui.set_enabled(open, false);
        ui.update(status, |l, _| l.set_message(m::no_storage()));
    }
    let mut initial = browser.as_mut().and_then(|browser| {
        b.value("open-path")
            .and_then(|path| browser.open_path(&mut ui, path))
    });
    if !files_app && let Some(handle) = b.handle("document") {
        // SAFETY: the launcher transfers this read-only file to this instance.
        initial = File::new(unsafe { OwnedHandle::from_raw(handle) })
            .ok()
            .map(|f| (String::from(b.value("document-name").unwrap_or("")), f));
    }
    let mut viewing = !files_app;
    loop {
        let Ok(event) = ui.wait(if initial.is_some() { 0 } else { player.next }) else {
            break;
        };
        if matches!(event, Event::CloseRequested) {
            break;
        }
        let back = matches!(
            event,
            Event::UnhandledKey {
                key: oscar_ui::Key::Back | oscar_ui::Key::Escape,
                ..
            }
        );
        let back_to_files =
            files_app && viewing && (back || matches!(event, Event::Activated(id) if id == open));
        let mut selected = initial.take();
        if !viewing && let Some(browser) = &mut browser {
            selected = selected.or_else(|| browser.event(&mut ui, &event));
        }
        match event {
            _ if back_to_files => {
                viewing = false;
                player.clear_photo(&mut ui);
                player.pause(&mut ui);
                player.media = None;
                ui.update(image, |i, _| i.set_picture(None));
                ui.set_visible(viewer, false);
                if let Some(browser) = &mut browser {
                    ui.set_visible(browser.page, true);
                }
                let _ = ui.set_title(&title);
            }
            Event::Activated(id) if id == open => {
                if let (Some(p), Ok(window)) = (&mut picker, ui.backend().picker_window()) {
                    if p.send(
                        None,
                        &["png", "jpg", "jpeg", "wav", "mp3", "avi", "mp4"],
                        window,
                    )
                    .is_ok()
                    {
                        ui.set_enabled(open, false);
                    } else {
                        ui.update(status, |l, _| l.set_message(m::open_failed()));
                    }
                }
            }
            Event::Ready(id) if Some(id) == source => {
                if let Some(reply) = picker.as_mut().and_then(|p| p.answer(0)) {
                    ui.set_enabled(open, true);
                    match reply {
                        Ok(Picked::File { name, file }) => {
                            if let Ok(file) = File::new(file) {
                                selected = Some((name, file));
                            } else {
                                ui.update(status, |l, _| l.set_message(m::open_failed()));
                            }
                        }
                        Ok(Picked::Canceled) => (),
                        Err(_) => {
                            ui.update(status, |l, _| l.set_message(m::open_failed()));
                        }
                    }
                }
            }
            Event::Activated(id) if id == zoom_in || id == zoom_out => {
                ui.update(photo, |p, _| {
                    p.magnify(if id == zoom_in { 1 } else { -1 }, None)
                });
            }
            Event::Activated(id) if id == play => {
                if player.next == u64::MAX {
                    player.next = sys::clock();
                    if let Some((_, Media::Mp4(movie))) = &mut player.media {
                        let elapsed = player.next.saturating_sub(player.paused_at);
                        player.video_due = player.video_due.saturating_add(elapsed);
                        if let Some(track) = &mut movie.audio {
                            track.due = track.due.saturating_add(elapsed);
                        }
                    } else {
                        player.video_due = player.next;
                    }
                    ui.update(play, |b, _| b.set_message(m::pause()));
                } else {
                    player.pause(&mut ui);
                }
            }
            _ => (),
        }
        if let Some((name, file)) = selected {
            viewing = true;
            if let Some(browser) = &browser {
                ui.set_visible(browser.page, false);
            }
            ui.set_visible(viewer, true);
            let _ = ui.set_title(oscar_file_chooser::leaf(&name));
            ui.update(status, |l, _| l.set_plain(""));
            match player.load(&mut ui, file) {
                Ok(()) => {
                    if let Some(browser) = &browser {
                        browser.seen(&name);
                    }
                }
                Err(why) => {
                    ui.update(status, |l, _| l.set_message(why));
                }
            }
        }
        if player.next <= sys::clock() {
            if let Err(why) = player.tick(&mut ui) {
                player.pause(&mut ui);
                ui.set_visible(play, false);
                ui.update(status, |l, _| l.set_message(why));
            }
        }
    }
    0
}
