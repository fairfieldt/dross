//! Scrawl updating itself: find a newer release, download it, verify it, and put it in place with the user's consent.
//!
//! A release is one signed JSON file (`stable.json`) beside immutable archives, served over HTTPS from the homelab
//! (see `tools/RELEASE-SCRAWL.md`). The signature uses a key whose public half is built into this program, so neither
//! the feed's host nor the network has to be trusted: a manifest that doesn't verify offers nothing. The archive it
//! names is checked by SHA-256 and size before anything is unpacked, and a macOS update must also carry the same
//! Developer ID team as the copy that's running.
//!
//! The user is asked before anything is downloaded and again before Scrawl restarts. On the way out, unsaved changes
//! are written to the document's ordinary autosave file and synced; if that can't be done, the update stops and the
//! document stays open. The new version's normal restore prompt then offers the text back.
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use ed25519_dalek::{Signature, VerifyingKey};
use oscar_scrawl::{Scrawl, autosave_path, m, shell::Files};
use oscar_ui::{Alert, Answer, Backend, Event, OpenDialog, Ui};
use serde::Deserialize;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::{
    cmp::Ordering,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    time::{Duration, Instant},
};

/// Where releases are published unless `SCRAWL_UPDATE_FEED` names another HTTPS feed (a test server, say).
const DEFAULT_FEED: &str = "https://webb3.tdf.sh/downloads/scrawl/stable.json";
/// The version this build says it is. A release build sets it; a development build is the crate's version.
pub const VERSION: &str = env!("SCRAWL_VERSION");
/// The production update key's public half, or a test key's in a test build (see build.rs).
const PUBLIC_KEY: &str = env!("SCRAWL_UPDATE_PUBKEY");
/// What the signature covers, before the manifest's own bytes, so it can't be mistaken for another kind of signature.
const SIGNING_CONTEXT: &[u8] = b"scrawl-update-v1\0";
const FEED_MOST: u64 = 256 << 10;
const ARCHIVE_MOST: u64 = 512 << 20;
/// How long a manifest is given, and how long one archive is.
const FEED_TIMEOUT: Duration = Duration::from_secs(30);
const ARCHIVE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// How often a running Scrawl asks again after a check that found nothing.
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// How soon it retries after a check that couldn't be made.
const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);

/// A dot-separated release number. A missing part counts as zero, so 1.2 is 1.2.0.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Version(Vec<u64>);

impl Version {
    fn parse(text: &str) -> Result<Self, String> {
        if text.is_empty()
            || text.len() > 64
            || !text
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(format!("not a release number: {text:?}"));
        }
        text.split('.')
            .map(|part| {
                part.parse::<u64>()
                    .map_err(|_| format!("not a release number: {text:?}"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Self)
    }
    fn higher_than(&self, other: &Self) -> bool {
        for at in 0..self.0.len().max(other.0.len()) {
            match self
                .0
                .get(at)
                .unwrap_or(&0)
                .cmp(other.0.get(at).unwrap_or(&0))
            {
                Ordering::Greater => return true,
                Ordering::Less => return false,
                Ordering::Equal => {}
            }
        }
        false
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (at, part) in self.0.iter().enumerate() {
            if at > 0 {
                f.write_str(".")?;
            }
            write!(f, "{part}")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
struct Asset {
    url: String,
    sha256: String,
    size: u64,
}

#[derive(Clone, Debug, Deserialize)]
struct Release {
    schema: u32,
    version: String,
    #[serde(default)]
    notes: String,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    #[serde(default)]
    macos: Option<Asset>,
    #[cfg_attr(not(windows), allow(dead_code))]
    #[serde(default)]
    windows: Option<Asset>,
}

#[derive(Deserialize)]
struct Envelope {
    payload: Box<RawValue>,
    signature: String,
}

/// What the update thread sends back to the window's thread.
enum Message {
    Checked(Result<Option<Manifest>, String>),
    Downloaded(Result<Staged, String>),
}

struct Manifest {
    release: Release,
    version: Version,
}

/// A verified new version, unpacked and ready to be put in place.
struct Staged {
    version: Version,
    artifact: PathBuf,
    /// Keeps the unpacked copy until the update is installed or given up.
    _temp: tempfile::TempDir,
}

enum Prompt {
    Available(Release),
    Downloading,
    Ready(Staged),
}

/// The update state of one running Scrawl. `shell::run_with` drives it: [`Updater::tick`] starts and collects work,
/// [`Updater::event`] takes the answers to its windows.
pub struct Updater {
    enabled: bool,
    feed: String,
    current: Version,
    started: bool,
    next_check: Instant,
    working: bool,
    /// A test build's moment to press the button it was asked to press.
    auto_accept_at: Option<Instant>,
    /// A test build's moment to put the clipboard in the document, so an update has unsaved work to keep.
    #[cfg(feature = "update-test-accept")]
    paste_at: Option<Instant>,
    tx: Sender<Message>,
    rx: Receiver<Message>,
    prompt: Option<(OpenDialog, Prompt)>,
}

impl Updater {
    pub fn new() -> Self {
        let current = Version::parse(VERSION).unwrap_or_else(|_| Version(vec![0]));
        let enabled = cfg!(any(windows, target_os = "macos"))
            && std::env::var_os("SCRAWL_UPDATE_CHECK").is_none_or(|off| off != "0");
        let feed =
            std::env::var("SCRAWL_UPDATE_FEED").unwrap_or_else(|_| String::from(DEFAULT_FEED));
        let (tx, rx) = mpsc::channel();
        if enabled && !feed.starts_with("https://") {
            eprintln!("scrawl: updates need an HTTPS feed, not {feed:?}");
        }
        let enabled = enabled && feed.starts_with("https://");
        Self {
            enabled,
            feed,
            current,
            started: false,
            next_check: Instant::now(),
            working: false,
            auto_accept_at: None,
            #[cfg(feature = "update-test-accept")]
            paste_at: None,
            tx,
            rx,
            prompt: None,
        }
    }

    /// Removes what an update that finished left in the program's folder. Called once a version has opened its window,
    /// so a version that couldn't start leaves the previous one in place for the restart helper to put back.
    pub fn tidy_after_update() {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        if let Some(bundle) = bundle_of(&exe) {
            let Some(above) = bundle.parent() else {
                return;
            };
            let Some(prefix) = bundle.file_name().and_then(|name| name.to_str()) else {
                return;
            };
            let Ok(entries) = fs::read_dir(above) else {
                return;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with(&format!(".{prefix}.old."))
                    || name.starts_with(&format!(".{prefix}.new."))
                {
                    let _ = fs::remove_dir_all(entry.path());
                }
            }
        }
        #[cfg(windows)]
        if let Some(above) = exe.parent() {
            let old = format!(
                "{}.old-",
                exe.file_name().unwrap_or_default().to_string_lossy()
            );
            if let Ok(entries) = fs::read_dir(above) {
                for entry in entries.flatten() {
                    if entry.file_name().to_string_lossy().starts_with(&old) {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
        }
    }

    fn platform_asset(release: &Release) -> Option<Asset> {
        #[cfg(windows)]
        {
            release.windows.clone()
        }
        #[cfg(target_os = "macos")]
        {
            release.macos.clone()
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = release;
            None
        }
    }

    fn check(&mut self) {
        self.working = true;
        self.next_check = Instant::now() + RETRY_AFTER;
        let feed = self.feed.clone();
        let current = self.current.clone();
        let tx = self.tx.clone();
        let _ = std::thread::Builder::new()
            .name(String::from("scrawl-update-check"))
            .spawn(move || {
                let _ = tx.send(Message::Checked(fetch_manifest(&feed, &current)));
            });
    }

    fn download(&mut self, release: Release, version: Version, asset: Asset) {
        self.working = true;
        let tx = self.tx.clone();
        let current = self.current.clone();
        let _ = std::thread::Builder::new()
            .name(String::from("scrawl-update-download"))
            .spawn(move || {
                let _ = tx.send(Message::Downloaded(
                    fetch_archive(&release, &current, &asset).map(|(artifact, temp)| Staged {
                        version,
                        artifact,
                        _temp: temp,
                    }),
                ));
            });
    }

    fn close_prompt<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if let Some((dialog, _)) = self.prompt.take() {
            dialog.close(ui);
        }
    }

    fn show<B: Backend>(&mut self, ui: &mut Ui<B>, prompt: Prompt, alert: Alert) {
        self.close_prompt(ui);
        #[cfg(feature = "update-test-accept")]
        let auto = std::env::var_os("SCRAWL_UPDATE_TEST_ACCEPT").is_some_and(|on| on == "1")
            && matches!(prompt, Prompt::Available(_) | Prompt::Ready(_));
        #[cfg(not(feature = "update-test-accept"))]
        let auto = false;
        match alert.open(ui) {
            Ok(dialog) => {
                self.prompt = Some((dialog, prompt));
                self.auto_accept_at = auto.then(|| Instant::now() + Duration::from_secs(2));
            }
            Err(error) => eprintln!("scrawl: no room for the update window: {error:?}"),
        }
    }

    fn show_available<B: Backend>(&mut self, ui: &mut Ui<B>, release: Release, version: Version) {
        let mut alert = Alert::new(
            m::update_title(),
            m::update_available(version.to_string(), self.current.to_string()),
        )
        .confirm(m::update_install());
        if !release.notes.trim().is_empty() {
            alert = alert.detail(m::update_notes(short(&release.notes, 1200)));
        }
        self.show(ui, Prompt::Available(release), alert);
    }

    fn show_downloading<B: Backend>(&mut self, ui: &mut Ui<B>, version: Version) {
        let alert = Alert::new(
            m::update_title(),
            m::update_downloading(version.to_string()),
        )
        .dismiss(m::ok());
        self.show(ui, Prompt::Downloading, alert);
    }

    fn show_ready<B: Backend>(&mut self, ui: &mut Ui<B>, staged: Staged) {
        let version = staged.version.to_string();
        let alert =
            Alert::new(m::update_title(), m::update_ready(version)).confirm(m::update_restart());
        self.show(ui, Prompt::Ready(staged), alert);
    }

    fn show_failed<B: Backend>(&mut self, ui: &mut Ui<B>, why: String) {
        let alert =
            Alert::new(m::update_title(), m::update_failed(short(&why, 600))).dismiss(m::ok());
        // Nothing more is asked about this one; the next check can offer it again.
        self.close_prompt(ui);
        match alert.open(ui) {
            Ok(_) => {}
            Err(error) => eprintln!("scrawl: no room for the update window: {error:?}"),
        }
    }

    fn received<B: Backend>(&mut self, message: Message, ui: &mut Ui<B>) {
        self.working = false;
        match message {
            Message::Checked(Ok(Some(manifest))) => {
                self.next_check = Instant::now() + CHECK_EVERY;
                self.show_available(ui, manifest.release, manifest.version);
            }
            Message::Checked(Ok(None)) => self.next_check = Instant::now() + CHECK_EVERY,
            Message::Checked(Err(why)) => {
                eprintln!("scrawl: update check: {why}");
                self.next_check = Instant::now() + RETRY_AFTER;
            }
            Message::Downloaded(Ok(staged)) => {
                self.close_prompt(ui);
                self.show_ready(ui, staged);
            }
            Message::Downloaded(Err(why)) => {
                eprintln!("scrawl: update download: {why}");
                self.next_check = Instant::now() + RETRY_AFTER;
                self.show_failed(ui, why);
            }
        }
    }
}

impl Default for Updater {
    fn default() -> Self {
        Self::new()
    }
}

impl Updater {
    /// What to do with the answer to a window. Both the user's button and a test build's stand-in come here.
    fn answer<B: Backend, F: Files>(
        &mut self,
        prompt: Prompt,
        answer: Answer,
        app: &mut Scrawl,
        ui: &mut Ui<B>,
        files: &mut F,
    ) {
        self.auto_accept_at = None;
        match prompt {
            Prompt::Available(release) => {
                if answer == Answer::Confirm {
                    let version =
                        Version::parse(&release.version).unwrap_or_else(|_| Version(vec![0]));
                    if let Some(asset) = Self::platform_asset(&release) {
                        self.download(release, version.clone(), asset);
                        self.show_downloading(ui, version);
                    }
                } else {
                    self.next_check = Instant::now() + CHECK_EVERY;
                }
            }
            // Closing the progress window doesn't stop the download: it still asks before anything is installed.
            Prompt::Downloading => {}
            Prompt::Ready(staged) => {
                if answer == Answer::Confirm {
                    if let Err(why) = keep_unsaved(app, files) {
                        eprintln!("scrawl: couldn't keep unsaved changes: {why:?}");
                        self.show_failed(ui, String::from("Scrawl couldn't save your unsaved changes, so it won't restart. Save the document yourself and try again."));
                    } else {
                        match install(&staged) {
                            Ok(()) => app.closed = true,
                            Err(why) => self.show_failed(ui, why),
                        }
                    }
                } else {
                    self.next_check = Instant::now() + CHECK_EVERY;
                }
            }
        }
    }
}

impl oscar_scrawl::shell::Host for Updater {
    fn tick<B: Backend, F: Files>(&mut self, app: &mut Scrawl, ui: &mut Ui<B>, files: &mut F) {
        if !self.enabled {
            return;
        }
        #[cfg(feature = "update-test-accept")]
        if let Some(at) = self.paste_at
            && Instant::now() >= at
        {
            self.paste_at = None;
            // Scrawl's PASTE command (lib.rs): the toolbars, menus and keyboard all reach the same command.
            app.handle(ui, Event::Command(10));
            self.check();
        }
        if !self.started {
            self.started = true;
            #[cfg(feature = "update-test-accept")]
            if std::env::var_os("SCRAWL_UPDATE_TEST_PASTE").is_some() {
                self.paste_at = Some(Instant::now() + Duration::from_secs(2));
                return;
            }
            #[cfg(feature = "update-test-accept")]
            if let Some(seconds) = std::env::var("SCRAWL_UPDATE_TEST_DELAY").ok().and_then(|seconds| seconds.parse::<u64>().ok()) {
                // A test that types before the update window opens.
                self.next_check = Instant::now() + Duration::from_secs(seconds);
                return;
            }
            self.check();
        }
        while let Ok(message) = self.rx.try_recv() {
            self.received(message, ui);
        }
        if let Some(at) = self.auto_accept_at
            && Instant::now() >= at
        {
            self.auto_accept_at = None;
            if let Some((dialog, prompt)) = self.prompt.take() {
                dialog.close(ui);
                self.answer(prompt, Answer::Confirm, app, ui, files);
            }
        }
        #[cfg(feature = "update-test-accept")]
        let waiting_to_paste = self.paste_at.is_some();
        #[cfg(not(feature = "update-test-accept"))]
        let waiting_to_paste = false;
        if !waiting_to_paste && self.prompt.is_none() && Instant::now() >= self.next_check {
            self.next_check = Instant::now() + RETRY_AFTER;
            self.check();
        }
    }

    fn event<B: Backend, F: Files>(
        &mut self,
        app: &mut Scrawl,
        ui: &mut Ui<B>,
        files: &mut F,
        event: &Event,
    ) -> bool {
        let Some((dialog, prompt)) = self.prompt.take() else {
            return false;
        };
        let Some(answer) = dialog.handle(event) else {
            self.prompt = Some((dialog, prompt));
            return false;
        };
        dialog.close(ui);
        self.answer(prompt, answer, app, ui, files);
        true
    }

    fn deadline(&self, now: u64) -> u64 {
        if !self.enabled {
            return u64::MAX;
        }
        let instant = Instant::now();
        let mut at = if !self.started || self.working {
            instant + Duration::from_millis(250)
        } else {
            self.next_check
        };
        if let Some(auto) = self.auto_accept_at {
            at = at.min(auto);
        }
        let wait = at
            .saturating_duration_since(instant)
            .as_nanos()
            .min(3_600_000_000_000) as u64;
        now.saturating_add(wait)
    }
}

/// A message for a person, cut to a length an alert can show without becoming a wall.
fn short(text: &str, most: usize) -> String {
    let text = text.trim().replace("\r\n", "\n");
    if text.chars().count() <= most {
        return text;
    }
    let mut cut: String = text.chars().take(most).collect();
    cut.push('…');
    cut
}

/// Writes the open document's text to its ordinary autosave file and syncs it. The new version's startup reads that
/// file and offers it back. A document with nothing unsaved needs nothing.
fn keep_unsaved<F: Files>(app: &Scrawl, files: &mut F) -> Result<(), F::Error> {
    if !app.is_changed() {
        return Ok(());
    }
    files.write(&autosave_path(app.path()), app.text().as_bytes())
}

fn client(timeout: Duration) -> Result<reqwest::blocking::Client, String> {
    #[cfg_attr(not(feature = "update-test-accept"), allow(unused_mut))]
    let mut builder = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .user_agent(format!("Scrawl/{VERSION}"));
    // A test build on a machine of one's own can name the CA that signed its test server's certificate. Release
    // builds don't compile this, and the feed's signature still has to verify, so it can't make an unsigned update
    // installable.
    #[cfg(feature = "update-test-accept")]
    if let Some(path) = std::env::var_os("SCRAWL_UPDATE_CA") {
        let pem = fs::read(&path).map_err(|e| format!("couldn't read the update CA: {e}"))?;
        let certificate = reqwest::Certificate::from_pem(&pem)
            .map_err(|e| format!("the update CA isn't a certificate: {e}"))?;
        builder = builder.add_root_certificate(certificate);
    }
    builder.build().map_err(|e| format!("no network: {e}"))
}

fn why(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

fn fetch_manifest(feed: &str, current: &Version) -> Result<Option<Manifest>, String> {
    let response = client(FEED_TIMEOUT)?
        .get(feed)
        .send()
        .map_err(|e| format!("couldn't reach the update server: {}", why(&e)))?;
    if !response.status().is_success() {
        return Err(format!("the update server answered {}", response.status()));
    }
    if response
        .content_length()
        .is_some_and(|length| length > FEED_MOST)
    {
        return Err(String::from("the update feed is too large"));
    }
    let mut bytes = Vec::new();
    response
        .take(FEED_MOST + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("couldn't read the update feed: {e}"))?;
    if bytes.len() as u64 > FEED_MOST {
        return Err(String::from("the update feed is too large"));
    }
    let release = verify_manifest(&bytes)?;
    let version = Version::parse(&release.version)?;
    if !version.higher_than(current) {
        return Ok(None);
    }
    if release.schema != 1 {
        return Err(format!(
            "this version of Scrawl doesn't understand update schema {}",
            release.schema
        ));
    }
    let Some(asset) = Updater::platform_asset(&release) else {
        return Ok(None);
    };
    if !asset.url.starts_with("https://") {
        return Err(String::from("the update archive isn't at an HTTPS address"));
    }
    if asset.size == 0 || asset.size > ARCHIVE_MOST {
        return Err(String::from("the update archive's size is wrong"));
    }
    let _ = asset;
    Ok(Some(Manifest { release, version }))
}

fn verify_manifest(bytes: &[u8]) -> Result<Release, String> {
    let envelope: Envelope = serde_json::from_slice(bytes)
        .map_err(|e| format!("the update feed isn't readable: {e}"))?;
    let key: [u8; 32] = BASE64
        .decode(PUBLIC_KEY)
        .map_err(|_| String::from("the update key in this build isn't readable"))?
        .try_into()
        .map_err(|_| String::from("the update key in this build isn't an Ed25519 key"))?;
    let key = VerifyingKey::from_bytes(&key)
        .map_err(|_| String::from("the update key in this build isn't an Ed25519 key"))?;
    let signature = BASE64
        .decode(&envelope.signature)
        .map_err(|_| String::from("the update feed's signature isn't readable"))?;
    let signature = Signature::from_slice(&signature)
        .map_err(|_| String::from("the update feed's signature isn't an Ed25519 signature"))?;
    let mut signed = Vec::with_capacity(SIGNING_CONTEXT.len() + envelope.payload.get().len());
    signed.extend_from_slice(SIGNING_CONTEXT);
    signed.extend_from_slice(envelope.payload.get().as_bytes());
    key.verify_strict(&signed, &signature)
        .map_err(|_| String::from("the update feed isn't signed with Scrawl's update key"))?;
    serde_json::from_str(envelope.payload.get())
        .map_err(|e| format!("the update feed isn't readable: {e}"))
}

fn fetch_archive(
    release: &Release,
    current: &Version,
    asset: &Asset,
) -> Result<(PathBuf, tempfile::TempDir), String> {
    let mut response = client(ARCHIVE_TIMEOUT)?
        .get(&asset.url)
        .send()
        .map_err(|e| format!("couldn't reach the update archive: {}", why(&e)))?;
    if !response.status().is_success() {
        return Err(format!(
            "the update server answered {} for the archive",
            response.status()
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length != asset.size)
    {
        return Err(String::from(
            "the update archive isn't the size the feed says",
        ));
    }
    let place = staging_place()?;
    let archive = place.path().join("update.zip");
    let mut file = fs::File::create(&archive)
        .map_err(|e| format!("couldn't make room for the update: {e}"))?;
    let mut hash = Sha256::new();
    let mut bytes = 0u64;
    let mut chunk = [0u8; 64 << 10];
    loop {
        let read = response
            .read(&mut chunk)
            .map_err(|e| format!("the download stopped: {e}"))?;
        if read == 0 {
            break;
        }
        bytes += read as u64;
        if bytes > asset.size {
            return Err(String::from(
                "the update archive is larger than the feed says",
            ));
        }
        hash.update(&chunk[..read]);
        file.write_all(&chunk[..read])
            .map_err(|e| format!("couldn't write the update: {e}"))?;
    }
    file.sync_all()
        .map_err(|e| format!("couldn't write the update: {e}"))?;
    if bytes != asset.size {
        return Err(String::from(
            "the update archive is smaller than the feed says",
        ));
    }
    let actual = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    if !actual.eq_ignore_ascii_case(asset.sha256.trim()) {
        return Err(String::from(
            "the update archive doesn't match the hash in the feed",
        ));
    }
    let artifact = unpack(&archive, place.path(), release, current)?;
    Ok((artifact, place))
}

fn staging_place() -> Result<tempfile::TempDir, String> {
    #[cfg(target_os = "macos")]
    {
        if let Some(bundle) = bundle_of(&std::env::current_exe().map_err(|e| e.to_string())?) {
            if let Some(above) = bundle.parent() {
                return tempfile::Builder::new()
                    .prefix(".scrawl-update-")
                    .tempdir_in(above)
                    .map_err(|e| format!("couldn't make room beside Scrawl: {e}"));
            }
        }
    }
    tempfile::Builder::new()
        .prefix("scrawl-update-")
        .tempdir()
        .map_err(|e| format!("couldn't make room for the update: {e}"))
}

#[cfg(target_os = "macos")]
fn unpack(
    archive: &Path,
    dir: &Path,
    _release: &Release,
    _current: &Version,
) -> Result<PathBuf, String> {
    let status = Command::new("ditto")
        .arg("-x")
        .arg("-k")
        .arg(archive)
        .arg(dir)
        .stdin(Stdio::null())
        .status()
        .map_err(|e| format!("couldn't unpack the update: {e}"))?;
    if !status.success() {
        return Err(String::from("couldn't unpack the update"));
    }
    let app = dir.join("Scrawl.app");
    if !app.is_dir() {
        return Err(String::from("the update doesn't hold Scrawl.app"));
    }
    let plist = app.join("Contents/Info.plist");
    let identifier = command_text(
        "plutil",
        &[
            "-extract",
            "CFBundleIdentifier",
            "raw",
            "-o",
            "-",
            plist.to_str().unwrap_or_default(),
        ],
    )?;
    if identifier.trim() != "com.fairfieldt.scrawl" {
        return Err(format!("the update is a different app: {identifier:?}"));
    }
    let verify = Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&app)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("couldn't check the update's signature: {e}"))?;
    if !verify.status.success() {
        return Err(format!(
            "the update's signature isn't valid: {}",
            String::from_utf8_lossy(&verify.stderr).trim()
        ));
    }
    let new_team = team_of(&app);
    if let Ok(exe) = std::env::current_exe()
        && let Some(installed) = bundle_of(&exe)
        && let Some(old_team) = team_of(&installed)
        && Some(&old_team) != new_team.as_ref()
    {
        return Err(String::from(
            "the update is signed by a different team than this copy of Scrawl",
        ));
    }
    Ok(app)
}

#[cfg(target_os = "macos")]
fn command_text(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("couldn't run {program}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "{program} didn't read the update: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The Developer ID team a signed macOS app carries, if it has one.
#[cfg(target_os = "macos")]
fn team_of(app: &Path) -> Option<String> {
    let output = Command::new("codesign")
        .args(["-d", "--verbose=4"])
        .arg(app)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stderr);
    text.lines()
        .find_map(|line| line.strip_prefix("TeamIdentifier="))
        .filter(|team| !team.is_empty() && *team != "not set")
        .map(String::from)
}

#[cfg(target_os = "macos")]
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let contents = exe.parent()?.parent()?;
    let bundle = contents.parent()?;
    (bundle.extension() == Some(std::ffi::OsStr::new("app"))).then(|| bundle.to_path_buf())
}

#[cfg(windows)]
fn unpack(
    archive: &Path,
    dir: &Path,
    _release: &Release,
    _current: &Version,
) -> Result<PathBuf, String> {
    let file = fs::File::open(archive).map_err(|e| format!("couldn't open the update: {e}"))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("the update isn't a zip: {e}"))?;
    let mut found = None;
    for at in 0..zip.len() {
        let entry = zip
            .by_index(at)
            .map_err(|e| format!("couldn't read the update: {e}"))?;
        let Some(path) = entry.enclosed_name() else {
            return Err(String::from("the update has an unsafe path"));
        };
        if path.components().count() == 1
            && path
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("scrawl.exe"))
        {
            found = Some(at);
            break;
        }
    }
    let at = found.ok_or_else(|| String::from("the update doesn't hold scrawl.exe"))?;
    let mut entry = zip
        .by_index(at)
        .map_err(|e| format!("couldn't read the update: {e}"))?;
    let exe = dir.join("scrawl.exe");
    let mut out = fs::File::create(&exe).map_err(|e| format!("couldn't write the update: {e}"))?;
    std::io::copy(&mut entry, &mut out).map_err(|e| format!("couldn't write the update: {e}"))?;
    out.sync_all()
        .map_err(|e| format!("couldn't write the update: {e}"))?;
    let mut magic = [0u8; 2];
    fs::File::open(&exe)
        .and_then(|mut f| f.read_exact(&mut magic))
        .map_err(|e| format!("couldn't read the update: {e}"))?;
    if &magic != b"MZ" {
        return Err(String::from("the update isn't a Windows program"));
    }
    Ok(exe)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn unpack(
    _archive: &Path,
    _dir: &Path,
    _release: &Release,
    _current: &Version,
) -> Result<PathBuf, String> {
    Err(String::from("updates aren't made for this system"))
}

#[cfg(target_os = "macos")]
fn install(staged: &Staged) -> Result<(), String> {
    let bundle = bundle_of(&std::env::current_exe().map_err(|e| e.to_string())?)
        .ok_or_else(|| String::from("Scrawl isn't running from Scrawl.app, so it can't update itself. Replace it by hand."))?;
    let above = bundle
        .parent()
        .ok_or_else(|| String::from("Scrawl.app has no folder"))?
        .to_path_buf();
    let pid = std::process::id();
    let incoming = above.join(format!(".Scrawl.app.new.{pid}"));
    let _ = fs::remove_dir_all(&incoming);
    fs::rename(&staged.artifact, &incoming)
        .map_err(|e| format!("couldn't put the update beside Scrawl: {e}"))?;
    let script = std::env::temp_dir().join(format!("scrawl-restart-{pid}.sh"));
    fs::write(&script, RESTART_SH).map_err(|e| format!("couldn't prepare the restart: {e}"))?;
    let mut command = Command::new("/bin/sh");
    command
        .arg(&script)
        .arg(pid.to_string())
        .arg(&bundle)
        .arg(&incoming);
    command.args(std::env::args_os().skip(1));
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
        .spawn()
        .map_err(|e| format!("couldn't prepare the restart: {e}"))?;
    Ok(())
}

/// Waits for the old Scrawl to quit, swaps the bundles, and opens the new one. If it doesn't stay up, it puts the old
/// one back. The old bundle stays beside the new one until the new version has opened and removes it (`tidy_after_update`).
#[cfg(target_os = "macos")]
const RESTART_SH: &str = r#"#!/bin/sh
pid=$1 bundle=$2 incoming=$3
shift 3
while kill -0 "$pid" 2>/dev/null; do sleep 0.2; done
old="$(dirname "$bundle")/.$(basename "$bundle").old.$$"
if ! mv "$bundle" "$old"; then exit 1; fi
if ! mv "$incoming" "$bundle"; then mv "$old" "$bundle"; exit 1; fi
xattr -dr com.apple.quarantine "$bundle" 2>/dev/null
if [ $# -gt 0 ]; then open -n "$bundle" --args "$@"; else open -n "$bundle"; fi
sleep 10
if ! pgrep -f "$bundle/Contents/MacOS/scrawl" >/dev/null 2>&1; then
    rm -rf "$bundle"
    mv "$old" "$bundle"
    open -n "$bundle"
fi
rm -f "$0"
"#;

#[cfg(windows)]
fn install(staged: &Staged) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("couldn't find Scrawl: {e}"))?;
    let above = exe
        .parent()
        .ok_or_else(|| String::from("Scrawl has no folder"))?
        .to_path_buf();
    let pid = std::process::id();
    let old = above.join(format!(
        "{}.old-{pid}",
        exe.file_name().unwrap_or_default().to_string_lossy()
    ));
    let _ = fs::remove_file(&old);
    fs::rename(&exe, &old).map_err(|e| format!("couldn't put the update in place: {e}"))?;
    if let Err(error) = fs::copy(&staged.artifact, &exe) {
        let _ = fs::rename(&old, &exe);
        return Err(format!("couldn't put the update in place: {error}"));
    }
    let script = std::env::temp_dir().join(format!("scrawl-restart-{pid}.ps1"));
    let text = restart_ps1(&exe, &old, &above, pid);
    if let Err(error) = fs::write(&script, text) {
        let _ = fs::remove_file(&exe);
        let _ = fs::rename(&old, &exe);
        return Err(format!("couldn't prepare the restart: {error}"));
    }
    let mut command = Command::new("powershell.exe");
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(&script);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000);
    if let Err(error) = command.spawn() {
        let _ = fs::remove_file(&exe);
        let _ = fs::rename(&old, &exe);
        return Err(format!("couldn't prepare the restart: {error}"));
    }
    Ok(())
}

#[cfg(windows)]
fn restart_ps1(exe: &Path, old: &Path, above: &Path, pid: u32) -> String {
    let quote = |text: &str| text.replace('\'', "''");
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| format!("'{}'", quote(&arg.to_string_lossy())))
        .collect();
    let start = if args.is_empty() {
        format!(
            "Start-Process -FilePath '{}' -WorkingDirectory '{}' -PassThru",
            quote(&exe.to_string_lossy()),
            quote(&above.to_string_lossy())
        )
    } else {
        format!(
            "Start-Process -FilePath '{}' -WorkingDirectory '{}' -ArgumentList @({}) -PassThru",
            quote(&exe.to_string_lossy()),
            quote(&above.to_string_lossy()),
            args.join(",")
        )
    };
    format!(
        r#"$ErrorActionPreference = 'SilentlyContinue'
$target = {pid}
while (Get-Process -Id $target) {{ Start-Sleep -Milliseconds 200 }}
$new = {start}
Start-Sleep -Seconds 6
if ($new -and $new.HasExited) {{
    Remove-Item -LiteralPath '{exe}' -Force
    Move-Item -LiteralPath '{old}' -Destination '{exe}' -Force
    Start-Process -FilePath '{exe}' -WorkingDirectory '{above}'
}}
Remove-Item -LiteralPath $MyInvocation.MyCommand.Path -Force
"#,
        exe = quote(&exe.to_string_lossy()),
        old = quote(&old.to_string_lossy()),
        above = quote(&above.to_string_lossy()),
    )
}

#[cfg(not(any(windows, target_os = "macos")))]
fn install(_staged: &Staged) -> Result<(), String> {
    Err(String::from("updates aren't made for this system"))
}

#[cfg(not(target_os = "macos"))]
fn bundle_of(_exe: &Path) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_numbers_compare_as_numbers() {
        let parse = |text| Version::parse(text).unwrap();
        assert!(parse("0.10.0").higher_than(&parse("0.9.9")));
        assert!(parse("1.0").higher_than(&parse("0.99.99")));
        assert!(!parse("0.2.0").higher_than(&parse("0.2.0")));
        assert!(!parse("0.2.0").higher_than(&parse("0.2.0.1")));
        assert!(Version::parse("0.2.x").is_err());
        assert!(Version::parse("").is_err());
    }

    #[test]
    fn a_feed_with_another_signature_offers_nothing() {
        let feed = br#"{"payload":{"schema":1,"version":"9.0.0"},"signature":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=="}"#;
        let error = verify_manifest(feed).unwrap_err();
        assert!(error.contains("isn't signed with Scrawl's update key"), "{error}");
    }

    #[test]
    fn only_the_payload_bytes_are_signed() {
        // Whitespace outside the payload isn't covered; changing the payload is.
        let feed = br#"{"payload":{"schema":1,"version":"0.2.0"},"signature":"AAAA"}"#;
        assert!(verify_manifest(feed).is_err());
    }
}
