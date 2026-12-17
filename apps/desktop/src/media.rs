use super::*;
use gpui_kit::{Image, ImageFormat, ObjectFit, RenderImage, img};
use gstreamer::{self as gst, prelude::*};
use gstreamer_app::AppSink;
use std::{process::Command, sync::Arc};
use tempfile::NamedTempFile;

const FAILED: &str = "Playback unavailable. Check your GStreamer codecs or save the file.";

pub struct Player {
    pipeline: gst::Element,
    sink: AppSink,
    frame: Option<Arc<RenderImage>>,
    playing: bool,
    failed: bool,
    _file: NamedTempFile,
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl Player {
    pub fn new(file: NamedTempFile) -> Result<Self> {
        gst::init().map_err(|_| FAILED)?;
        let sink = AppSink::builder()
            .caps(
                &gst::Caps::builder("video/x-raw")
                    .field("format", "BGRA")
                    .field("width", 800i32)
                    .field("height", 450i32)
                    .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
                    .build(),
            )
            .max_buffers(2)
            .drop(true)
            .build();
        let uri = url::Url::from_file_path(file.path()).map_err(|_| FAILED)?;
        let pipeline = gst::ElementFactory::make("playbin")
            .property("video-sink", &sink)
            .property("uri", uri.as_str())
            .build()
            .map_err(|_| FAILED)?;
        #[cfg(test)]
        pipeline.set_property(
            "audio-sink",
            gst::ElementFactory::make("fakesink")
                .property("sync", true)
                .build()
                .map_err(|_| FAILED)?,
        );
        pipeline
            .set_state(gst::State::Playing)
            .map_err(|_| FAILED)?;
        Ok(Self {
            pipeline,
            sink,
            frame: None,
            playing: true,
            failed: false,
            _file: file,
        })
    }

    fn seek(&mut self, delta: i64) {
        let now = self.position();
        let target = now.saturating_add_signed(delta);
        let _ = self.pipeline.seek_simple(
            gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT,
            gst::ClockTime::from_seconds(target),
        );
    }

    fn position(&self) -> u64 {
        self.pipeline
            .query_position::<gst::ClockTime>()
            .map_or(0, |t| t.seconds())
    }

    fn tick(&mut self, w: &mut Window) {
        if let Some(bus) = self.pipeline.bus() {
            while let Some(message) = bus.pop() {
                match message.view() {
                    gst::MessageView::Error(_) => {
                        self.failed = true;
                        self.playing = false;
                    }
                    gst::MessageView::Eos(_) => {
                        self.playing = false;
                        self.seek(-(self.position() as i64));
                        let _ = self.pipeline.set_state(gst::State::Paused);
                    }
                    _ => {}
                }
            }
        }
        let Some(sample) = self.sink.try_pull_sample(gst::ClockTime::ZERO) else {
            return;
        };
        let Some(buffer) = sample.buffer() else {
            return;
        };
        let Ok(map) = buffer.map_readable() else {
            return;
        };
        if let Some(image) = image::RgbaImage::from_raw(800, 450, map.as_slice().to_vec()) {
            let frame = RenderImage::new(vec![image::Frame::new(image)]);
            if let Some(old) = self.frame.replace(Arc::new(frame)) {
                let _ = w.drop_image(old);
            }
        }
    }

    pub fn render(&self, cx: &mut Cx) -> Div {
        let mut panel = stack();
        if self.failed {
            return muted(cx, FAILED);
        }
        if let Some(frame) = &self.frame {
            panel = panel.child(
                img(frame.clone())
                    .object_fit(ObjectFit::Contain)
                    .w_full()
                    .h(px(330.)),
            );
        }
        let length = self
            .pipeline
            .query_duration::<gst::ClockTime>()
            .map_or(0, |t| t.seconds());
        let clock = |s: u64| format!("{}:{:02}", s / 60, s % 60);
        panel.child(
            row()
                .child(button(cx, "rewind", "−10 s", false, |s, _, _| {
                    if let Some(p) = s.player() {
                        p.seek(-10)
                    }
                }))
                .child(button(
                    cx,
                    "play",
                    if self.playing { "Pause" } else { "Play" },
                    true,
                    |s, _, _| {
                        if let Some(p) = s.player() {
                            p.playing = !p.playing;
                            let _ = p.pipeline.set_state(if p.playing {
                                gst::State::Playing
                            } else {
                                gst::State::Paused
                            });
                        }
                    },
                ))
                .child(button(cx, "forward", "+10 s", false, |s, _, _| {
                    if let Some(p) = s.player() {
                        p.seek(10)
                    }
                }))
                .child(muted(
                    cx,
                    format!("{} / {}", clock(self.position()), clock(length)),
                )),
        )
    }
}

impl Cairn {
    fn player(&mut self) -> Option<&mut Player> {
        match &mut self.preview {
            Some((_, files::Preview::Player(p))) => Some(p),
            _ => None,
        }
    }

    pub fn video_tick(&mut self, w: &mut Window) {
        if let Some(player) = self.player()
            && player.playing
        {
            player.tick(w);
            w.request_animation_frame()
        }
    }
}

pub struct Pdf {
    file: Arc<NamedTempFile>,
    page: u32,
    image: Arc<Image>,
}

impl Pdf {
    pub fn load(file: Arc<NamedTempFile>, page: u32) -> Result<Self> {
        let output = Command::new("pdftocairo")
            .args([
                "-png",
                "-singlefile",
                "-scale-to",
                "1440",
                "-f",
                &page.to_string(),
                "-l",
                &page.to_string(),
            ])
            .arg(file.path())
            .arg("-")
            .output()
            .map_err(|_| "Install Poppler to preview PDF files.")?;
        if !output.status.success() || !output.stdout.starts_with(b"\x89PNG") {
            return Err("No such page or unreadable PDF.".into());
        }
        Ok(Self {
            file,
            page,
            image: Image::from_bytes(ImageFormat::Png, output.stdout).into(),
        })
    }

    pub fn render(&self, key: &str, cx: &mut Cx) -> Div {
        let mut buttons = row().child(muted(cx, format!("Page {}", self.page)));
        for (name, page) in [("Previous", self.page - 1), ("Next", self.page + 1)] {
            if page == 0 {
                continue;
            }
            let file = self.file.clone();
            let key = key.to_owned();
            buttons = buttons.child(button(cx, name, name, false, move |s, w, c| {
                let file = file.clone();
                let key = key.clone();
                s.request(
                    w,
                    c,
                    move |_| Self::load(file, page),
                    move |s, pdf, _, _| s.preview = Some((key, files::Preview::Pdf(pdf))),
                )
            }))
        }
        stack().child(buttons).child(
            img(self.image.clone())
                .object_fit(ObjectFit::Contain)
                .w_full()
                .h(px(740.)),
        )
    }
}

pub fn diagrams(message: &str) -> impl Iterator<Item = &str> {
    message.split("```").skip(1).step_by(2).filter_map(|block| {
        let (kind, source) = block.split_once('\n')?;
        (matches!(kind.trim(), "mermaid" | "mmd") && source.len() <= 32768).then_some(source)
    })
}

pub fn diagram(source: &str) -> Result<Arc<Image>> {
    if source.lines().count() > 500 {
        return Err("Diagram too large".into());
    }
    let svg = mermaid_rs_renderer::render(source).map_err(|_| "Unable to render diagram")?;
    Ok(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> NamedTempFile {
        let file = NamedTempFile::new().unwrap();
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/artifacts")
            .join(name);
        std::fs::copy(source, file.path()).unwrap();
        file
    }

    #[test]
    fn native_player_decodes_video_and_audio() {
        for name in ["walkthrough.mp4", "notes.wav"] {
            let player = Player::new(fixture(name)).unwrap();
            let timeout = gst::ClockTime::from_seconds(8);
            let (result, state, _) = player.pipeline.state(timeout);
            assert!(result.is_ok(), "{name}");
            assert_eq!(state, gst::State::Playing);
            if name.ends_with("mp4") {
                let sample = player.sink.try_pull_sample(timeout).expect("decoded frame");
                assert_eq!(sample.buffer().unwrap().size(), 800 * 450 * 4);
            }
            assert!(player.pipeline.query_duration::<gst::ClockTime>().is_some());
        }
    }

    #[test]
    fn renders_a_pdf_page_and_rejects_a_missing_page() {
        let file = Arc::new(fixture("review.pdf"));
        assert!(Pdf::load(file.clone(), 1).is_ok());
        assert!(Pdf::load(file, 2).is_err());
    }

    #[test]
    fn supported_diagrams_render_from_markdown() {
        for source in [
            "graph LR\nA-->B",
            "stateDiagram-v2\nA --> B",
            "sequenceDiagram\nA->>B: Hello",
            "pie\n\"Done\": 4",
        ] {
            let markdown = format!("\x60\x60\x60mermaid\n{source}\n\x60\x60\x60");
            let code = diagrams(&markdown).next().unwrap();
            assert!(diagram(code).is_ok(), "{source}")
        }
    }
}
