//! Media for the views: avatars, inline images and video, GIF frames,
//! link previews (a child module of `update`).

use super::*;

impl FluxChat {
    /// Whether the room a view belongs to has its images hidden with the
    /// header toggle (thread views follow their room).
    pub(crate) fn room_media_hidden(&self, view_key: &str) -> bool {
        !self.hidden_media_rooms.is_empty()
            && self.hidden_media_rooms.contains(fluxchat_core::timeline::real_room_id(view_key))
    }

    /// Whether a message's image/video stays behind a "Show" button: the
    /// room's own toggle (hides everything, ours included), else the media
    /// preview setting (everywhere, or in public rooms) unless it's ours.
    /// Media that was clicked open always shows.
    pub(crate) fn media_hidden(&self, view_key: &str, msg: &fluxchat_core::MessageInfo) -> bool {
        use fluxchat_core::profile::MediaPreviews;
        let has_media = msg.image_mxc.is_some() || msg.is_video;
        if !has_media || self.revealed_media.contains(&msg.event_id) {
            return false;
        }
        if self.room_media_hidden(view_key) {
            return true;
        }
        if msg.sender == self.user_id {
            return false;
        }
        match self.media_previews.media {
            MediaPreviews::On => false,
            MediaPreviews::Off => true,
            MediaPreviews::Private => {
                let room = fluxchat_core::timeline::real_room_id(view_key);
                self.rooms.iter().any(|r| r.room_id == room && r.is_public)
            }
        }
    }

    pub(crate) fn resolve_avatars(&mut self, mxc_uris: Vec<String>) -> Task<Message> {
        // Skip avatars that are cached, already being fetched, or failed
        // recently — callers pass every avatar in a room on every update.
        let mut uncached: Vec<String> = Vec::new();
        for mxc in mxc_uris {
            if self.avatar_cache.contains_key(&mxc) || self.avatar_pending.contains(&mxc) {
                continue;
            }
            if self.avatar_failed.get(&mxc).is_some_and(|retry_at| std::time::Instant::now() < *retry_at) {
                continue;
            }
            self.avatar_pending.insert(mxc.clone());
            uncached.push(mxc);
        }
        if uncached.is_empty() {
            return Task::none();
        }
        let core = self.core.clone();
        Task::perform(
            async move {
                use futures_util::StreamExt;
                use matrix_sdk::media::{MediaRequestParameters, MediaFormat};
                use matrix_sdk::ruma::events::room::MediaSource;
                use matrix_sdk::ruma::MxcUri;

                let client = match core.get_client().await {
                    Ok(c) => c,
                    Err(_) => return uncached.into_iter().map(|mxc| (mxc, crate::message::AvatarFetch::Failed)).collect(),
                };
                futures_util::stream::iter(uncached)
                    .map(|mxc| {
                        let client = client.clone();
                        async move {
                            let source = MediaSource::Plain(<&MxcUri>::from(mxc.as_str()).to_owned());
                            let thumb = MediaRequestParameters {
                                source: source.clone(),
                                format: MediaFormat::Thumbnail(matrix_sdk::media::MediaThumbnailSettings::new(
                                    matrix_sdk::ruma::UInt::new(40).unwrap(),
                                    matrix_sdk::ruma::UInt::new(40).unwrap(),
                                )),
                            };
                            use crate::message::AvatarFetch;
                            let missing = |e: &matrix_sdk::Error| e.as_client_api_error()
                                .is_some_and(|e| e.status_code.as_u16() == 404);
                            // Try the thumbnail first, then the full file —
                            // unless the server says the file doesn't exist.
                            let data = match client.media().get_media_content(&thumb, true).await {
                                Ok(d) => AvatarFetch::Got(d),
                                Err(e) if missing(&e) => AvatarFetch::Missing,
                                Err(_) => {
                                    let full = MediaRequestParameters { source, format: MediaFormat::File };
                                    match client.media().get_media_content(&full, true).await {
                                        Ok(d) => AvatarFetch::Got(d),
                                        Err(e) if missing(&e) => AvatarFetch::Missing,
                                        Err(_) => AvatarFetch::Failed,
                                    }
                                }
                            };
                            (mxc, data)
                        }
                    })
                    .buffer_unordered(AVATAR_FETCH_CONCURRENCY)
                    .collect::<Vec<_>>()
                    .await
            },
            Message::AvatarsResolved,
        )
    }

    /// Load inline images for `view_key`'s messages (cache first, then the
    /// event itself so encrypted media decrypts). `view_key` may be a pane
    /// that isn't the main view.
    pub(crate) fn resolve_images(&mut self, view_key: &str, messages: &[fluxchat_core::MessageInfo]) -> Task<Message> {
        let mut tasks = Vec::new();
        for msg in messages {
            // Hidden media isn't fetched until it's clicked open.
            if self.media_hidden(view_key, msg) {
                continue;
            }
            if let Some(ref mxc) = msg.image_mxc {
                if self.image_cache.contains_key(mxc) || self.image_cache_pending.contains(mxc)
                    || self.image_failed.get(mxc).is_some_and(|t| t.elapsed() < IMAGE_RETRY_AFTER)
                {
                    continue;
                }
                // Cache read, base64 and the download all happen off the UI
                // thread; both paths end in ImageResolved.
                self.image_cache_pending.insert(mxc.clone());
                let core = self.core.clone();
                let mxc_clone = mxc.clone();
                let event_id = msg.event_id.clone();
                let is_video = msg.is_video;
                let real_room = fluxchat_core::timeline::real_room_id(view_key).to_string();
                tasks.push(Task::perform(
                    async move {
                        let cache_key = format!("iced_img:{mxc_clone}");
                        let cached = {
                            let core = core.clone();
                            let cache_key = cache_key.clone();
                            tokio::task::spawn_blocking(move || read_cached_image(&core.db, &cache_key))
                                .await
                                .ok()
                                .flatten()
                        };
                        if let Some(data) = cached {
                            return Some((mxc_clone, data));
                        }
                        let client = core.get_client().await.ok()?;
                        let _permit = MEDIA_FETCHES.acquire().await.ok()?;
                        // Try event-based fetch first (handles encrypted media).
                        // A video's image is its thumbnail: the event's own
                        // media is the video.
                        let event_result = if is_video {
                            video_thumbnail_bytes(&client, &real_room, &event_id).await
                        } else {
                            fluxchat_core::media::get_event_media_bytes(&client, &real_room, &event_id).await
                                .ok()
                                .map(|(bytes, _mime)| bytes)
                        };
                        let data = match event_result {
                            Some(bytes) => bytes,
                            None => {
                                use matrix_sdk::media::{MediaRequestParameters, MediaFormat};
                                use matrix_sdk::ruma::events::room::MediaSource;
                                use matrix_sdk::ruma::MxcUri;
                                let mxc_uri = <&MxcUri>::from(mxc_clone.as_str());
                                let req = MediaRequestParameters {
                                    source: MediaSource::Plain(mxc_uri.to_owned()),
                                    format: MediaFormat::File,
                                };
                                let data = client.media().get_media_content(&req, true).await.ok()?;
                                // In an encrypted room this is ciphertext (the
                                // event fetch, which has the keys, failed):
                                // never show or cache it.
                                if !looks_like_image(&data) {
                                    return None;
                                }
                                data
                            }
                        };
                        // Persist for instant display on restart (detached:
                        // dropping the JoinHandle doesn't cancel it).
                        let to_store = data.clone();
                        drop(tokio::task::spawn_blocking(move || core.db.cache_media(&cache_key, &to_store)));
                        Some((mxc_clone, data))
                    },
                    {
                        let mxc = mxc.clone();
                        move |result| match result {
                            Some((mxc, data)) => Message::ImageResolved(mxc, data),
                            None => Message::ImageFailed(mxc.clone()),
                        }
                    },
                ));
            }
            // Generate thumbnails for videos without server-provided thumbnails
            if msg.is_video && msg.image_mxc.is_none() {
                if let Some(ref vmxc) = msg.video_mxc {
                    let thumb_key = format!("video_thumb:{vmxc}");
                    if self.image_cache.contains_key(&thumb_key) || self.image_cache_pending.contains(&thumb_key)
                        || self.image_failed.get(&thumb_key).is_some_and(|t| t.elapsed() < IMAGE_RETRY_AFTER)
                    {
                        continue;
                    }
                    self.image_cache_pending.insert(thumb_key.clone());
                    let core = self.core.clone();
                    let event_id = msg.event_id.clone();
                    let real_room = fluxchat_core::timeline::real_room_id(view_key).to_string();
                    let cache_key = format!("iced_img:{thumb_key}");
                    tasks.push(Task::perform(
                        async move {
                            // Cached thumbnail (dimensions read from its header).
                            let cached = {
                                let core = core.clone();
                                let cache_key = cache_key.clone();
                                tokio::task::spawn_blocking(move || {
                                    let data = core.db.get_cached_media(&cache_key)?;
                                    if data.len() <= 100 {
                                        return None;
                                    }
                                    let (w, h) = image::ImageReader::new(std::io::Cursor::new(&data))
                                        .with_guessed_format().ok()?
                                        .into_dimensions().ok()?;
                                    Some((data, w, h))
                                }).await.ok().flatten()
                            };
                            if let Some((data, w, h)) = cached {
                                return Preview::Ready(data, w, h);
                            }
                            let Ok(client) = core.get_client().await else { return Preview::Failed };
                            let fetched = {
                                let Ok(_permit) = MEDIA_FETCHES.acquire().await else { return Preview::Failed };
                                fluxchat_core::media::get_event_media_bytes(&client, &real_room, &event_id).await
                            };
                            let Ok((data, _mime)) = fetched else { return Preview::Failed };
                            // GStreamer reads a file and blocks: off the async workers.
                            let frame = tokio::task::spawn_blocking(move || {
                                let tmp = TempFile(std::env::temp_dir().join(format!("fluxchat_thumb_{}.tmp", safe_file_stem(&event_id))));
                                write_private(&tmp.0, &data).ok()?;
                                Some(extract_video_thumbnail(&tmp.0))
                            }).await;
                            let (data, w, h) = match frame {
                                Ok(Some(Some(thumb))) => thumb,
                                // The temp file couldn't be written.
                                Ok(None) => return Preview::Failed,
                                // No frame in it we can decode (or the decoder
                                // panicked): the same next time.
                                Ok(Some(None)) | Err(_) => return Preview::Unavailable,
                            };
                            let to_store = data.clone();
                            drop(tokio::task::spawn_blocking(move || core.db.cache_media(&cache_key, &to_store)));
                            Preview::Ready(data, w, h)
                        },
                        move |preview| preview_message(thumb_key.clone(), preview),
                    ));
                }
            }
            // PDFs: their first page, rendered here (and cached). Not where
            // the room's images are hidden: the page isn't shown there, and
            // making it means downloading the file.
            let is_pdf = msg.file_mimetype.as_deref() == Some("application/pdf")
                && !self.room_media_hidden(view_key);
            let small = msg.file_size.is_none_or(|s| s <= PDF_PREVIEW_MAX_BYTES);
            if let (true, true, Some(fmxc)) = (is_pdf, small, msg.file_mxc.as_ref()) {
                let key = format!("pdf_preview:{fmxc}");
                if self.image_cache.contains_key(&key) || self.image_cache_pending.contains(&key)
                    || self.image_failed.get(&key).is_some_and(|t| t.elapsed() < IMAGE_RETRY_AFTER)
                {
                    continue;
                }
                self.image_cache_pending.insert(key.clone());
                let core = self.core.clone();
                let event_id = msg.event_id.clone();
                let real_room = fluxchat_core::timeline::real_room_id(view_key).to_string();
                let cache_key = format!("iced_img:{key}");
                tasks.push(Task::perform(
                    async move {
                        let cached = {
                            let core = core.clone();
                            let cache_key = cache_key.clone();
                            tokio::task::spawn_blocking(move || {
                                let data = core.db.get_cached_media(&cache_key)?;
                                let (w, h) = image::ImageReader::new(std::io::Cursor::new(&data))
                                    .with_guessed_format().ok()?.into_dimensions().ok()?;
                                Some((data, w, h))
                            }).await.ok().flatten()
                        };
                        if let Some((data, w, h)) = cached {
                            return Preview::Ready(data, w, h);
                        }
                        let Ok(client) = core.get_client().await else { return Preview::Failed };
                        let fetched = {
                            let Ok(_permit) = MEDIA_FETCHES.acquire().await else { return Preview::Failed };
                            fluxchat_core::media::get_event_media_bytes(&client, &real_room, &event_id).await
                        };
                        let Ok((data, _mime)) = fetched else { return Preview::Failed };
                        let page = tokio::task::spawn_blocking(move || {
                            fluxchat_core::media::pdf_preview(&data, PDF_PREVIEW_WIDTH)
                        }).await.ok().flatten();
                        // Encrypted, broken, or beyond the renderer: the same
                        // next time.
                        let Some((png, w, h)) = page else { return Preview::Unavailable };
                        let to_store = png.clone();
                        drop(tokio::task::spawn_blocking(move || core.db.cache_media(&cache_key, &to_store)));
                        Preview::Ready(png, w, h)
                    },
                    move |preview| preview_message(key.clone(), preview),
                ));
            }
            // Location cards: composed OSM tile preview (fetched once, cached).
            if let Some((geo, key)) = msg.geo_uri.as_deref().map(|g| (g.to_string(), fluxchat_core::map::map_cache_key(g))) {
                let Some(key) = key else { continue };
                if self.image_cache.contains_key(&key) || self.image_cache_pending.contains(&key)
                    || self.image_failed.get(&key).is_some_and(|t| t.elapsed() < IMAGE_RETRY_AFTER)
                {
                    continue;
                }
                let Some((lat, lon)) = fluxchat_core::map::parse_geo_uri(&geo) else { continue };
                self.image_cache_pending.insert(key.clone());
                let core = self.core.clone();
                let failed_key = key.clone();
                tasks.push(Task::perform(
                    async move {
                        let cache_key = format!("iced_img:{key}");
                        let cached = {
                            let core = core.clone();
                            let cache_key = cache_key.clone();
                            tokio::task::spawn_blocking(move || read_cached_image(&core.db, &cache_key))
                                .await.ok().flatten()
                        };
                        if let Some(data) = cached {
                            return Some((key, data, fluxchat_core::map::MAP_W, fluxchat_core::map::MAP_H));
                        }
                        let _permit = MEDIA_FETCHES.acquire().await.ok()?;
                        let (png, w, h) = fluxchat_core::map::fetch_map_preview(lat, lon).await?;
                        let to_store = png.clone();
                        drop(tokio::task::spawn_blocking(move || core.db.cache_media(&cache_key, &to_store)));
                        Some((key, png, w, h))
                    },
                    move |result| match result {
                        Some((key, data, w, h)) => Message::VideoThumbResolved(key, data, w, h),
                        None => Message::ImageFailed(failed_key),
                    },
                ));
            }
        }
        if tasks.is_empty() { Task::none() } else { Task::batch(tasks) }
    }

    /// Decode a loaded image's animation frames again (from the image cache)
    /// if it's a GIF / animated WebP whose frames were evicted.
    pub(crate) fn ensure_gif_frames(&mut self, mxc: &str) -> Task<Message> {
        let pending = format!("frames:{mxc}");
        if !self.image_cache.contains_key(mxc)
            || self.gif_frames_cache.contains_key(mxc)
            || self.image_cache_pending.contains(&pending)
        {
            return Task::none();
        }
        // Stays pending if it isn't animated, so it's checked only once.
        self.image_cache_pending.insert(pending);
        let core = self.core.clone();
        let mxc = mxc.to_string();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let data = read_cached_image(&core.db, &format!("iced_img:{mxc}"))?;
                    let is_webp = animated_kind(&data)?;
                    let frames = decode_gif_frames(&core, &mxc, data, is_webp)?;
                    Some((mxc, frames))
                }).await.ok().flatten()
            },
            |result| match result {
                Some((mxc, frames)) => Message::GifFramesResolved(mxc, frames),
                None => Message::Noop,
            },
        )
    }

    /// A preview request that brought nothing. `verdict`: the server said it
    /// has none (counted, and each time waits longer); otherwise it couldn't
    /// be asked.
    pub(super) fn note_preview_miss(&mut self, url: String, verdict: bool) {
        self.url_previews_pending.remove(&url);
        let now = std::time::Instant::now();
        // Links nothing has shown for a week are forgotten, and the list
        // never grows past what a busy week of links comes to.
        self.url_preview_failed.retain(|_, miss| now.duration_since(miss.at) < PREVIEW_MISS_KEPT);
        if self.url_preview_failed.len() >= PREVIEW_MISS_LIMIT {
            let oldest = self.url_preview_failed.iter().min_by_key(|(_, miss)| miss.at).map(|(url, _)| url.clone());
            if let Some(oldest) = oldest {
                self.url_preview_failed.remove(&oldest);
            }
        }
        let misses = self.url_preview_failed.get(&url).map_or(0, |miss| miss.misses);
        let misses = if verdict { misses.saturating_add(1) } else { misses };
        self.url_preview_failed.insert(url, crate::state::PreviewMiss { at: now, misses });
    }

    /// Spawn URL preview fetches for any uncached URLs in the given messages.
    pub(super) fn resolve_url_previews(&mut self, messages: &[fluxchat_core::MessageInfo]) -> Task<Message> {
        if !self.prefs.url_previews {
            return Task::none();
        }
        let mut tasks = Vec::new();
        for msg in messages {
            for url in extract_urls(&msg.body) {
                if self.url_previews.contains_key(&url) || self.url_previews_pending.contains(&url)
                    || self.url_preview_failed.get(&url).is_some_and(|miss| miss.waiting())
                {
                    continue;
                }
                self.url_previews_pending.insert(url.clone());
                let core = self.core.clone();
                let url_clone = url.clone();
                tasks.push(Task::perform(
                    async move {
                        let outcome = match core.get_client().await {
                            Ok(client) => fluxchat_core::preview::get_url_preview(
                                &client,
                                &core.preview_cache,
                                &url_clone,
                            ).await.map_err(|_| ()),
                            Err(_) => Err(()),
                        };
                        (url_clone, outcome)
                    },
                    |(url, outcome)| url_preview_message(url, outcome),
                ));
            }
        }
        if tasks.is_empty() {
            Task::none()
        } else {
            Task::batch(tasks)
        }
    }
}

/// What a preview request came to. A miss is its own message: the URL must
/// not look unasked, or the next timeline update asks for it again. `Err`:
/// the server couldn't be asked at all.
pub(super) fn url_preview_message(url: String, outcome: Result<Option<fluxchat_core::UrlPreview>, ()>) -> Message {
    match outcome {
        Ok(Some(preview)) => Message::UrlPreviewFetched(url, Some(preview)),
        Ok(None) => Message::UrlPreviewFailed(url),
        Err(()) => Message::UrlPreviewUnreachable(url),
    }
}

/// Create a video player with rotation handling and framerate fallback.
/// Always uses a custom pipeline with `videoflip method=automatic` for correct orientation.
pub(super) fn create_video_player(uri: &url::Url) -> Result<iced_video_player::Video, iced_video_player::Error> {
    // Always use custom pipeline with videoflip for rotation support
    let pipeline_str = format!(
        "playbin uri=\"{}\" video-sink=\"videoflip method=automatic ! videorate ! videoscale ! videoconvert ! appsink name=iced_video drop=true caps=video/x-raw,format=NV12,pixel-aspect-ratio=1/1\"",
        uri.as_str()
    );
    let pipeline = gstreamer::parse::launch(&pipeline_str)?
        .downcast::<gstreamer::Pipeline>()
        .map_err(|_| iced_video_player::Error::Cast)?;

    let video_sink: gstreamer::Element = pipeline.property("video-sink");
    let pad = video_sink.pads().first().cloned().unwrap();
    let pad = pad.dynamic_cast::<gstreamer::GhostPad>().unwrap();
    let bin = pad
        .parent_element()
        .unwrap()
        .downcast::<gstreamer::Bin>()
        .unwrap();
    let video_sink = bin.by_name("iced_video").unwrap();
    let video_sink = video_sink
        .downcast::<gstreamer_app::AppSink>()
        .map_err(|_| iced_video_player::Error::Cast)?;

    iced_video_player::Video::from_gst_pipeline(pipeline, video_sink, None)
}

/// What a preview task reports for its `key`. A file nothing can be drawn
/// from reports nothing, so its key stays pending and it's looked at once:
/// reported as a failure it was downloaded again every `IMAGE_RETRY_AFTER`,
/// with the same result.
pub(super) fn preview_message(key: String, preview: Preview) -> Message {
    match preview {
        Preview::Ready(data, w, h) => Message::VideoThumbResolved(key, data, w, h),
        Preview::Unavailable => Message::Noop,
        Preview::Failed => Message::ImageFailed(key),
    }
}

/// A temp file that goes away with this, whichever way its scope ends.
pub(super) struct TempFile(std::path::PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Write `data` to a new file only this user can read. The temp folder is
/// shared on Linux, and what goes here is decrypted media; a file (or link)
/// someone else put at `path` is replaced, never written through.
pub(super) fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let _ = std::fs::remove_file(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(data)
}

/// Sets a pipeline back to Null when dropped. GStreamer doesn't free one
/// that's let go of in any other state: its threads stay, and so does the
/// file it was reading, deleted or not.
pub(super) struct StopOnDrop(gstreamer::Pipeline);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        let _ = self.0.set_state(gstreamer::State::Null);
    }
}

/// A raw RGB frame's pixels as `width * 3` bytes per row. GStreamer pads
/// each row to a multiple of four bytes; read as if it didn't, every row of
/// a frame whose width isn't a multiple of four starts a little further off
/// (a slanted picture in the wrong colours).
pub(super) fn packed_rgb(data: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let row = (width as usize).checked_mul(3)?;
    let rows = height as usize;
    if row == 0 || rows == 0 {
        return None;
    }
    let padded = row.checked_add(3)? & !3;
    let stride = [padded, row].into_iter()
        .find(|stride| stride.checked_mul(rows - 1).and_then(|n| n.checked_add(row)).is_some_and(|n| n <= data.len()))?;
    Some(data.chunks(stride).take(rows).flat_map(|line| &line[..row]).copied().collect())
}

/// Extract the first frame of a video as a PNG thumbnail using GStreamer.
/// Reads rotation metadata via GstDiscoverer for reliable orientation.
/// Fits within a 400x400 bounding box, preserving aspect ratio.
pub(super) fn extract_video_thumbnail(path: &std::path::Path) -> Option<(Vec<u8>, u32, u32)> {
    gstreamer::init().ok()?;
    let uri = url::Url::from_file_path(path).ok()?;

    // Read rotation from container metadata via Discoverer
    let mut rotation = 0u32;
    if let Ok(discoverer) = gstreamer_pbutils::Discoverer::new(gstreamer::ClockTime::from_seconds(5)) {
        if let Ok(info) = discoverer.discover_uri(uri.as_str()) {
            let check_tags = |tags: &gstreamer::TagListRef| -> Option<u32> {
                let val = tags.get::<gstreamer::tags::ImageOrientation>()?;
                let s = val.get();
                tracing::info!("Video orientation tag: {s}");
                match s {
                    "rotate-90" => Some(90),
                    "rotate-180" => Some(180),
                    "rotate-270" => Some(270),
                    _ => None,
                }
            };
            if let Some(tags) = info.tags() {
                if let Some(r) = check_tags(&tags) {
                    rotation = r;
                }
            }
            if rotation == 0 {
                for stream in info.video_streams() {
                    if let Some(tags) = stream.tags() {
                        if let Some(r) = check_tags(&tags) {
                            rotation = r;
                            break;
                        }
                    }
                }
            }
        }
    }

    // Extract raw frame (no videoflip — we rotate manually for reliability)
    let pipeline_str = format!(
        "uridecodebin uri=\"{}\" ! videoconvert ! video/x-raw,format=RGB ! appsink name=sink max-buffers=1 drop=true",
        uri.as_str()
    );
    let pipeline = StopOnDrop(gstreamer::parse::launch(&pipeline_str).ok()?
        .downcast::<gstreamer::Pipeline>().ok()?);

    let sink = pipeline.0.by_name("sink")?
        .downcast::<gstreamer_app::AppSink>().ok()?;

    pipeline.0.set_state(gstreamer::State::Playing).ok()?;
    // Until the first frame is there, or it's clear there won't be one (no
    // decoder for it, not a video): an error ends the wait at once instead
    // of after both timeouts.
    let settled = pipeline.0.bus()?.timed_pop_filtered(
        gstreamer::ClockTime::from_seconds(5),
        &[gstreamer::MessageType::Error, gstreamer::MessageType::AsyncDone],
    );
    let failed = settled.is_some_and(|m| m.type_() == gstreamer::MessageType::Error);
    pipeline.0.state(gstreamer::ClockTime::ZERO).0.ok()?;

    // After an error there's a frame only if it's there already.
    let wait = if failed { gstreamer::ClockTime::ZERO } else { gstreamer::ClockTime::from_seconds(5) };
    let sample = sink.try_pull_sample(wait)?;
    let caps = sample.caps()?;
    let s = caps.structure(0)?;
    let width = u32::try_from(s.get::<i32>("width").ok()?).ok()?;
    let height = u32::try_from(s.get::<i32>("height").ok()?).ok()?;

    let buffer = sample.buffer()?;
    let map = buffer.map_readable().ok()?;
    let rgb = packed_rgb(map.as_slice(), width, height)?;
    drop(pipeline);

    let img = image::RgbImage::from_raw(width, height, rgb)?;

    // Apply rotation from metadata
    let rotated = match rotation {
        90 => image::DynamicImage::ImageRgb8(img).rotate90().to_rgb8(),
        180 => image::DynamicImage::ImageRgb8(img).rotate180().to_rgb8(),
        270 => image::DynamicImage::ImageRgb8(img).rotate270().to_rgb8(),
        _ => img,
    };
    let (rw, rh) = rotated.dimensions();

    // Fit within 350x500 CSS-point box
    let max_w = 350u32;
    let max_h = 500u32;
    let scale = (max_w as f64 / rw as f64).min(max_h as f64 / rh as f64).min(1.0);
    // At least a pixel each way, however thin the frame.
    let new_w = ((rw as f64 * scale) as u32).max(1);
    let new_h = ((rh as f64 * scale) as u32).max(1);

    let resized = image::imageops::resize(&rotated, new_w, new_h, image::imageops::FilterType::Triangle);

    let mut png_buf = Vec::new();
    {
        let encoder = image::codecs::png::PngEncoder::new(&mut png_buf);
        use image::ImageEncoder;
        encoder.write_image(resized.as_raw(), new_w, new_h, image::ExtendedColorType::Rgb8).ok()?;
    }

    tracing::info!("Video thumbnail generated: {new_w}x{new_h} pixels (from {rw}x{rh} rotated frame)");
    Some((png_buf, new_w, new_h))
}

/// Guess MIME type from file extension. The video types are the ones the
/// player takes (`video_temp_path`): a `.mov` screen recording sent as a
/// plain file gets a download card instead of the player.
pub(super) fn mime_from_extension(filename: &str) -> String {
    let ext = filename.rsplit_once('.').map(|(_, ext)| ext.to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "ogv" => "video/ogg",
        "avi" => "video/x-msvideo",
        "mp3" => "audio/mpeg",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
    .to_string()
}

/// Extract URLs from message text (the first five).
pub(crate) fn extract_urls(text: &str) -> Vec<String> {
    text.split_whitespace()
        // What a sentence puts in front: "(https://…", "<https://…>", quotes.
        .map(|w| w.trim_start_matches(['(', '[', '<', '`', '"', '\'']))
        .filter(|w| (w.starts_with("http://") || w.starts_with("https://")) && w.len() > 10)
        .take(5)
        // The end a link in the text has too: cut short, the preview was
        // asked for a page that doesn't exist.
        .map(|w| crate::html::trim_url_end(w).to_string())
        .collect()
}

/// Whether `data` starts like an image format we display. The RIFF and
/// `ftyp` containers hold video too (AVI, MP4): only their image kinds count,
/// or a video stored where an image belongs is taken for one.
pub(super) fn looks_like_image(data: &[u8]) -> bool {
    const FTYP_IMAGES: [&[u8]; 6] = [b"avif", b"avis", b"heic", b"heix", b"mif1", b"msf1"];
    data.len() > 100 && (
        data.starts_with(&[0x89, 0x50, 0x4E, 0x47]) || // PNG
        data.starts_with(&[0xFF, 0xD8, 0xFF]) ||       // JPEG
        data.starts_with(b"GIF") ||                     // GIF
        (data.starts_with(b"RIFF") && &data[8..12] == b"WEBP") ||
        (&data[4..8] == b"ftyp" && FTYP_IMAGES.contains(&&data[8..12])) // AVIF/HEIF
    )
}

/// Where a video message says its thumbnail is.
pub(super) fn video_thumbnail_source(
    event: &matrix_sdk::ruma::events::AnySyncTimelineEvent,
) -> Option<matrix_sdk::ruma::events::room::MediaSource> {
    use matrix_sdk::ruma::events::room::message::MessageType;
    use matrix_sdk::ruma::events::{AnySyncMessageLikeEvent, AnySyncTimelineEvent, SyncMessageLikeEvent};
    let AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(SyncMessageLikeEvent::Original(msg))) = event else {
        return None;
    };
    let MessageType::Video(video) = &msg.content.msgtype else { return None };
    video.info.as_ref()?.thumbnail_source.clone()
}

/// A cached inline image, if present and plausibly an image (a failed fetch
/// once stored garbage; such entries are dropped so they're re-fetched).
pub(super) fn read_cached_image(db: &fluxchat_core::AppDb, cache_key: &str) -> Option<Vec<u8>> {
    let data = db.get_cached_media(cache_key)?;
    if !looks_like_image(&data) {
        tracing::warn!("Cached image data for {cache_key} is invalid ({} bytes), re-fetching", data.len());
        db.remove_cached_media(cache_key);
        return None;
    }
    Some(data)
}

/// Decode animation frames for a GIF, or a WebP transcoded to GIF (the
/// transcode is cached as `iced_gif:` since NeuQuant is slow), on a blocking
/// thread.
pub(super) fn gif_frames_task(core: std::sync::Arc<fluxchat_core::AppState>, mxc: String, data: Vec<u8>, is_webp: bool) -> Task<Message> {
    Task::perform(
        async move {
            let key = mxc.clone();
            let frames = tokio::task::spawn_blocking(move || decode_gif_frames(&core, &key, data, is_webp))
            .await
            .map_err(|e| tracing::warn!("GIF decode task for {mxc} failed: {e}"))
            .ok()
            .flatten()?;
            Some((mxc, frames))
        },
        |result| match result {
            Some((mxc, frames)) => Message::GifFramesResolved(mxc, frames),
            None => Message::Noop,
        },
    )
}

/// Animation frames of a GIF, or of an animated WebP (transcoded to GIF and
/// cached as `iced_gif:`). Blocking: run under `spawn_blocking`.
pub(super) fn decode_gif_frames(core: &fluxchat_core::AppState, mxc: &str, data: Vec<u8>, is_webp: bool) -> Option<crate::anim::Anim> {
    let gif_bytes = if is_webp {
        let key = format!("iced_gif:{mxc}");
        let cached = core.db.get_cached_media(&key)
            .filter(|b| b.len() >= 3 && &b[..3] == b"GIF");
        match cached {
            Some(bytes) => bytes,
            None => {
                let gb = webp_to_gif_bytes(&data)?;
                core.db.cache_media(&key, &gb);
                gb
            }
        }
    } else {
        data
    };
    crate::anim::decode(gif_bytes)
}

/// Whether image bytes are a GIF, or a WebP (possibly animated).
pub(super) fn animated_kind(data: &[u8]) -> Option<bool> {
    if data.len() >= 3 && &data[..3] == b"GIF" {
        Some(false)
    } else if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some(true)
    } else {
        None
    }
}

/// `s` reduced to `[A-Za-z0-9_-]` (event IDs, names from other users), so
/// it can't change directories or pick a file type.
pub(super) fn safe_file_stem(s: &str) -> String {
    let stem: String = s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(80)
        .collect();
    if stem.is_empty() { "file".into() } else { stem }
}

/// Temp file for playing a video. Both parts of the name come from other
/// people (the event and its file name), so: a sanitized event ID, and the
/// extension only if it's a known video type. Otherwise a sender could write
/// outside the temp folder (`../`) or have the fallback "open with default
/// app" run a script (`.command`, `.app`, …).
pub(super) fn video_temp_path(event_id: &str, filename: &str) -> std::path::PathBuf {
    const VIDEO_EXTS: &[&str] = &["mp4", "m4v", "mov", "webm", "mkv", "ogv", "avi"];
    let ext = filename.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .filter(|e| VIDEO_EXTS.contains(&e.as_str()))
        .unwrap_or_else(|| "mp4".into());
    std::env::temp_dir().join(format!("fluxchat_video_{}.{ext}", safe_file_stem(event_id)))
}

/// How making a preview image (a video's first frame, a PDF's first page)
/// went.
pub(super) enum Preview {
    Ready(Vec<u8>, u32, u32),
    /// The file was fetched and nothing can be drawn from it.
    Unavailable,
    /// The file couldn't be fetched.
    Failed,
}

/// How long a URL without a preview is remembered after it was last asked for.
pub(super) const PREVIEW_MISS_KEPT: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 60 * 60);

/// URLs without a preview remembered at once.
pub(super) const PREVIEW_MISS_LIMIT: usize = 2000;

#[cfg(test)]
mod temp_path_tests {
    use super::*;

    #[test]
    fn video_temp_paths_stay_in_temp_with_video_extensions() {
        let tmp = std::env::temp_dir();
        for (eid, name) in [
            ("$abc", "../../../Library/LaunchAgents/x.plist"),
            ("$../../evil", "clip.command"),
            ("$e", "movie.MOV"),
            ("", ""),
        ] {
            let p = video_temp_path(eid, name);
            assert_eq!(p.parent(), Some(tmp.as_path()), "{p:?}");
            let ext = p.extension().unwrap().to_str().unwrap();
            assert!(["mp4", "mov"].contains(&ext), "{p:?}");
        }
        assert_eq!(video_temp_path("$e", "movie.MOV").extension().unwrap(), "mov");
    }
}

#[cfg(test)]
mod media_tests {
    use super::*;
    use crate::state::PreviewMiss;
    use fluxchat_core::MessageInfo;

    fn text(body: &str) -> MessageInfo {
        MessageInfo { event_id: "$t".into(), sender: "@a:x".into(), body: body.into(), ..Default::default() }
    }

    fn pdf(id: &str) -> MessageInfo {
        MessageInfo {
            event_id: id.into(), sender: "@a:x".into(), body: "doc.pdf".into(),
            file_mxc: Some(format!("mxc://x/{id}")), file_mimetype: Some("application/pdf".into()),
            file_size: Some(1000), ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_url_the_server_has_no_preview_for_is_not_asked_for_on_every_update() {
        let mut app = crate::panes::flow_tests::app();
        let url = "https://example.org/page";
        let msgs = vec![text("see https://example.org/page")];
        assert_eq!(app.resolve_url_previews(&msgs).units(), 1);
        assert!(app.url_previews_pending.contains(url));
        // The same list again (a reaction, a receipt): still in flight.
        assert_eq!(app.resolve_url_previews(&msgs).units(), 0);

        // No preview (most servers have them turned off).
        let _ = app.update(url_preview_message(url.into(), Ok(None)));
        assert!(app.url_previews_pending.is_empty());
        assert_eq!(app.resolve_url_previews(&msgs).units(), 0, "asked again with every timeline update");

        // Asked once more when the wait is over.
        if let Some(long_ago) = std::time::Instant::now().checked_sub(PreviewMiss::retry_after(1)) {
            app.url_preview_failed.insert(url.into(), PreviewMiss { at: long_ago, misses: 1 });
            assert_eq!(app.resolve_url_previews(&msgs).units(), 1);
        }
    }

    /// Ten minutes between tries, for as long as the message was on screen,
    /// was 128 requests in a month for one dead link.
    #[tokio::test]
    async fn a_url_that_keeps_having_no_preview_is_asked_for_less_and_less() {
        let mut app = crate::panes::flow_tests::app();
        let url = "https://example.org/gone";
        let msgs = vec![text("see https://example.org/gone")];
        let waits: Vec<_> = (1..=5).map(PreviewMiss::retry_after).collect();
        assert!(waits.windows(2).all(|w| w[0] <= w[1]) && waits[0] < waits[3], "{waits:?}");
        assert_eq!(waits[4], std::time::Duration::from_secs(24 * 60 * 60), "once a day at most");
        // (A machine up for less than a wait can't be put that far back: the
        // rest is skipped there.)
        let ago = |wait: std::time::Duration| std::time::Instant::now().checked_sub(wait);
        for (miss, wait) in (1..=5u32).zip(waits) {
            assert_eq!(app.resolve_url_previews(&msgs).units(), 1, "miss {miss}: not asked once its wait was over");
            let _ = app.update(url_preview_message(url.into(), Ok(None)));
            assert_eq!(app.url_preview_failed[url].misses, miss);
            // A second short of the wait it is left alone; after it, asked.
            let Some(nearly) = ago(wait - std::time::Duration::from_secs(1)) else { return };
            app.url_preview_failed.get_mut(url).unwrap().at = nearly;
            assert_eq!(app.resolve_url_previews(&msgs).units(), 0, "miss {miss}: asked before its wait was over");
            let Some(over) = ago(wait) else { return };
            app.url_preview_failed.get_mut(url).unwrap().at = over;
        }
    }

    #[tokio::test]
    async fn a_preview_the_server_could_not_be_asked_for_is_tried_again_soon_and_not_held_against_the_url() {
        let mut app = crate::panes::flow_tests::app();
        let url = "https://example.org/page";
        let msgs = vec![text("see https://example.org/page")];
        // Offline: three tries that never reached the server.
        for _ in 0..3 {
            let _ = app.resolve_url_previews(&msgs);
            let _ = app.update(url_preview_message(url.into(), Err(())));
            assert!(app.url_previews_pending.is_empty());
            assert_eq!(app.url_preview_failed[url].misses, 0);
            assert_eq!(app.resolve_url_previews(&msgs).units(), 0, "asked again at once while offline");
            let Some(a_minute_ago) = std::time::Instant::now().checked_sub(PreviewMiss::retry_after(0)) else { return };
            app.url_preview_failed.get_mut(url).unwrap().at = a_minute_ago;
        }
        assert!(PreviewMiss::retry_after(0) < PreviewMiss::retry_after(1));
        // Back online, and the server has none: the first real miss.
        let _ = app.resolve_url_previews(&msgs);
        let _ = app.update(url_preview_message(url.into(), Ok(None)));
        assert_eq!(app.url_preview_failed[url].misses, 1);
        // One that arrives later clears nothing it shouldn't: the preview is kept.
        let _ = app.update(Message::UrlPreviewUnreachable("https://example.org/other".into()));
        assert_eq!(app.url_preview_failed["https://example.org/other"].misses, 0);
    }

    /// Offline, the lag meter sent a request every 30 s into a dead
    /// connection: 400 errors in a month's log.
    #[tokio::test]
    async fn a_lag_ping_that_fails_is_tried_less_and_less_and_not_at_all_while_sync_is_down() {
        let mut app = crate::panes::flow_tests::app();
        assert!(app.lag_ping_due(), "every slow tick while all is well");
        assert!(app.lag_ping_due());
        // Slow ticks sat out after each failure in a row.
        let mut sat_out = Vec::new();
        for _ in 0..7 {
            let _ = app.update(Message::LagPingFailed);
            let mut ticks = 0;
            while !app.lag_ping_due() {
                ticks += 1;
                assert!(ticks <= LAG_SIT_OUT_MAX, "never asked again");
            }
            sat_out.push(ticks);
        }
        assert_eq!(sat_out, [1, 3, 7, 15, LAG_SIT_OUT_MAX, LAG_SIT_OUT_MAX, LAG_SIT_OUT_MAX]);
        // An answer puts it back to every tick.
        let _ = app.update(Message::LagPingFailed);
        let _ = app.update(Message::SyncEvent(SyncEvent::SyncLag(40)));
        assert!(app.lag_ping_due() && app.lag_ping_due());
        assert_eq!(app.sync_lag_ms, 40);
        // Sync says the connection is down: it retries by itself, we don't pile on.
        app.sync_status = Some("reconnecting\u{2026}".into());
        assert!(!app.lag_ping_due());
        app.sync_status = None;
        assert!(app.lag_ping_due());
    }

    #[tokio::test]
    async fn urls_without_a_preview_are_not_remembered_for_ever() {
        let mut app = crate::panes::flow_tests::app();
        let now = std::time::Instant::now();
        let Some(last_month) = now.checked_sub(PREVIEW_MISS_KEPT + std::time::Duration::from_secs(60)) else { return };
        app.url_preview_failed.insert("https://old.example".into(), PreviewMiss { at: last_month, misses: 9 });
        for i in 0..PREVIEW_MISS_LIMIT {
            app.url_preview_failed.insert(format!("https://example.org/{i}"), PreviewMiss { at: now, misses: 1 });
        }
        let _ = app.update(Message::UrlPreviewFailed("https://example.org/new".into()));
        assert!(!app.url_preview_failed.contains_key("https://old.example"), "a week unasked: forgotten");
        assert!(app.url_preview_failed.contains_key("https://example.org/new"));
        assert!(app.url_preview_failed.len() <= PREVIEW_MISS_LIMIT, "{}", app.url_preview_failed.len());
    }

    #[tokio::test]
    async fn a_preview_that_arrives_is_kept_and_a_miss_is_its_own_message() {
        let preview = fluxchat_core::UrlPreview {
            url: "https://example.org".into(), title: Some("Example".into()),
            description: None, image_url: None, site_name: None,
        };
        assert!(matches!(
            url_preview_message("https://example.org".into(), Ok(Some(preview))),
            Message::UrlPreviewFetched(_, Some(_)),
        ));
        assert!(matches!(url_preview_message("https://example.org".into(), Ok(None)), Message::UrlPreviewFailed(_)));
        assert!(matches!(url_preview_message("https://example.org".into(), Err(())), Message::UrlPreviewUnreachable(_)));
    }

    #[tokio::test]
    async fn pdf_first_pages_are_not_fetched_where_the_rooms_images_are_hidden() {
        let mut app = crate::panes::flow_tests::app();
        app.hidden_media_rooms.insert("!hidden:x".into());
        assert_eq!(app.resolve_images("!hidden:x", &[pdf("$a")]).units(), 0);
        assert_eq!(app.resolve_images("thread::!hidden:x::$root", &[pdf("$a")]).units(), 0, "threads follow their room");
        assert!(app.image_cache_pending.is_empty());
        // Elsewhere, and here once the room's images show again.
        assert_eq!(app.resolve_images("!other:x", &[pdf("$b")]).units(), 1);
        app.hidden_media_rooms.clear();
        assert_eq!(app.resolve_images("!hidden:x", &[pdf("$a")]).units(), 1);
        assert!(app.image_cache_pending.contains("pdf_preview:mxc://x/$a"));
    }

    fn event(content: serde_json::Value) -> matrix_sdk::ruma::events::AnySyncTimelineEvent {
        serde_json::from_value(serde_json::json!({
            "type": "m.room.message",
            "event_id": "$e:x",
            "sender": "@a:x",
            "origin_server_ts": 1_700_000_000_000u64,
            "content": content,
        })).unwrap()
    }

    #[test]
    fn a_videos_picture_is_its_thumbnail_not_the_video() {
        use matrix_sdk::ruma::events::room::MediaSource;
        let plain = video_thumbnail_source(&event(serde_json::json!({
            "msgtype": "m.video", "body": "clip.mp4", "url": "mxc://x/video",
            "info": { "thumbnail_url": "mxc://x/thumb" },
        })));
        assert!(matches!(plain, Some(MediaSource::Plain(uri)) if uri == "mxc://x/thumb"));
        // In an encrypted room the thumbnail has keys of its own.
        let encrypted = video_thumbnail_source(&event(serde_json::json!({
            "msgtype": "m.video", "body": "clip.mp4",
            "file": {
                "url": "mxc://x/video", "v": "v2", "iv": "AAAAAAAAAAAAAAAAAAAAAA",
                "hashes": { "sha256": "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU" },
                "key": { "kty": "oct", "key_ops": ["encrypt", "decrypt"], "alg": "A256CTR", "ext": true,
                    "k": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA" },
            },
            "info": { "thumbnail_file": {
                "url": "mxc://x/thumb", "v": "v2", "iv": "AAAAAAAAAAAAAAAAAAAAAA",
                "hashes": { "sha256": "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU" },
                "key": { "kty": "oct", "key_ops": ["encrypt", "decrypt"], "alg": "A256CTR", "ext": true,
                    "k": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA" },
            } },
        })));
        assert!(matches!(encrypted, Some(MediaSource::Encrypted(file)) if file.url == "mxc://x/thumb"));
        // None to fetch: its first frame is used instead.
        assert!(video_thumbnail_source(&event(serde_json::json!({
            "msgtype": "m.video", "body": "clip.mp4", "url": "mxc://x/video",
        }))).is_none());
        assert!(video_thumbnail_source(&event(serde_json::json!({
            "msgtype": "m.image", "body": "cat.png", "url": "mxc://x/cat",
            "info": { "thumbnail_url": "mxc://x/thumb" },
        }))).is_none());
    }

    #[test]
    fn video_files_are_not_taken_for_images() {
        let with = |head: &[u8]| {
            let mut data = head.to_vec();
            data.resize(200, 0);
            data
        };
        assert!(looks_like_image(&with(&[0x89, b'P', b'N', b'G'])));
        assert!(looks_like_image(&with(&[0xFF, 0xD8, 0xFF, 0xE0])));
        assert!(looks_like_image(&with(b"GIF89a")));
        assert!(looks_like_image(&with(b"RIFF\x10\0\0\0WEBPVP8 ")));
        assert!(looks_like_image(&with(b"\0\0\0\x1cftypavif")));
        // What a video's thumbnail used to be stored as.
        assert!(!looks_like_image(&with(b"\0\0\0\x18ftypisom")));
        assert!(!looks_like_image(&with(b"\0\0\0\x14ftypqt  ")));
        assert!(!looks_like_image(&with(b"RIFF\x10\0\0\0AVI LIST")));
        assert!(!looks_like_image(&with(&[0x1A, 0x45, 0xDF, 0xA3])));
        assert!(!looks_like_image(&[0x89, b'P', b'N', b'G']), "too short to be one");
    }

    #[test]
    fn a_file_nothing_can_be_drawn_from_is_not_fetched_again() {
        // No report: its key stays pending, so `resolve_images` skips it.
        assert!(matches!(preview_message("video_thumb:mxc://x/v".into(), Preview::Unavailable), Message::Noop));
        // A failed download is tried again later.
        assert!(matches!(
            preview_message("video_thumb:mxc://x/v".into(), Preview::Failed),
            Message::ImageFailed(key) if key == "video_thumb:mxc://x/v",
        ));
        assert!(matches!(
            preview_message("pdf_preview:mxc://x/p".into(), Preview::Ready(vec![1], 2, 3)),
            Message::VideoThumbResolved(key, _, 2, 3) if key == "pdf_preview:mxc://x/p",
        ));
    }

    #[test]
    fn padded_rgb_rows_are_packed() {
        // 2×2: six bytes a row, padded to eight.
        let padded = [1, 2, 3, 4, 5, 6, 0, 0, 7, 8, 9, 10, 11, 12, 0, 0];
        assert_eq!(packed_rgb(&padded, 2, 2).unwrap(), [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        // The last row may come without its padding.
        assert_eq!(packed_rgb(&padded[..14], 2, 2).unwrap(), [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        // A width that needs none, and rows that came packed already.
        let tight: Vec<u8> = (0..24).collect();
        assert_eq!(packed_rgb(&tight, 4, 2).unwrap(), tight);
        assert_eq!(packed_rgb(&tight[..12], 2, 2).unwrap(), &tight[..12]);
        // Not a whole frame.
        assert!(packed_rgb(&tight[..11], 2, 2).is_none());
        assert!(packed_rgb(&tight, 0, 2).is_none());
        assert!(packed_rgb(&tight, u32::MAX, u32::MAX).is_none());
    }

    fn scratch_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("fluxchat-media-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn temp_media_is_private_and_never_written_through_a_link() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch_dir("private");
        let path = dir.join("fluxchat_thumb_x.tmp");
        // Someone else's link, waiting where the file will go.
        let victim = dir.join("victim");
        std::fs::write(&victim, b"mine").unwrap();
        std::os::unix::fs::symlink(&victim, &path).unwrap();
        {
            let tmp = TempFile(path.clone());
            write_private(&tmp.0, b"decrypted").unwrap();
            assert_eq!(std::fs::read(&victim).unwrap(), b"mine");
            assert_eq!(std::fs::read(&path).unwrap(), b"decrypted");
            let meta = std::fs::symlink_metadata(&path).unwrap();
            assert!(meta.is_file());
            assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        }
        assert!(!path.exists(), "gone with its scope");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A three-frame, 18×16, all-red video (raw frames in an AVI), or `None`
    /// where this GStreamer can't make one.
    fn red_video(dir: &std::path::Path) -> Option<std::path::PathBuf> {
        gstreamer::init().ok()?;
        let path = dir.join("red.avi");
        let pipeline = gstreamer::parse::launch(&format!(
            "videotestsrc num-buffers=3 pattern=red ! video/x-raw,format=I420,width=18,height=16,framerate=5/1 \
             ! avimux ! filesink location=\"{}\"",
            path.display(),
        )).ok()?;
        pipeline.set_state(gstreamer::State::Playing).ok()?;
        let done = pipeline.bus()?.timed_pop_filtered(
            gstreamer::ClockTime::from_seconds(10),
            &[gstreamer::MessageType::Eos, gstreamer::MessageType::Error],
        );
        let _ = pipeline.set_state(gstreamer::State::Null);
        done.filter(|m| m.type_() == gstreamer::MessageType::Eos).map(|_| path)
    }

    /// Whether this process holds `path` open.
    #[cfg(target_os = "linux")]
    fn held_open(path: &std::path::Path) -> bool {
        std::fs::read_dir("/proc/self/fd").unwrap()
            .filter_map(|fd| std::fs::read_link(fd.ok()?.path()).ok())
            .any(|target| target == path)
    }

    #[test]
    fn a_video_whose_width_is_not_a_multiple_of_four_gets_a_straight_thumbnail() {
        let dir = scratch_dir("thumb");
        let Some(video) = red_video(&dir) else {
            eprintln!("skipped: no GStreamer test source / AVI muxer here");
            return;
        };
        // 18 px: 54 bytes a row, which GStreamer pads to 56.
        let (png, w, h) = extract_video_thumbnail(&video).expect("a frame");
        assert_eq!((w, h), (18, 16));
        let img = image::load_from_memory(&png).unwrap().to_rgb8();
        for (x, y, p) in img.enumerate_pixels() {
            assert!(p.0[0] > 200 && p.0[1] < 60 && p.0[2] < 60, "pixel {x},{y} is {:?}, not red", p.0);
        }
        #[cfg(target_os = "linux")]
        assert!(!held_open(&video));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_no_frame_comes_out_of_is_let_go_of() {
        if gstreamer::init().is_err() {
            return;
        }
        let dir = scratch_dir("garbage");
        let path = dir.join("not-a-video.mp4");
        std::fs::write(&path, vec![0u8; 64 * 1024]).unwrap();
        let started = std::time::Instant::now();
        assert!(extract_video_thumbnail(&path).is_none());
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "an error doesn't wait out the timeouts");
        assert!(!held_open(&path), "the pipeline was stopped: it kept the file, and its threads");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn videos_the_player_takes_are_sent_as_videos() {
        for name in ["clip.mp4", "Screen Recording.MOV", "a.b.webm", "x.mkv", "x.m4v", "x.ogv", "x.avi"] {
            assert!(mime_from_extension(name).starts_with("video/"), "{name}");
            // The same list the player goes by for what it's handed.
            let ext = name.rsplit_once('.').unwrap().1.to_ascii_lowercase();
            assert_eq!(video_temp_path("$e", name).extension().unwrap().to_str(), Some(ext.as_str()));
        }
        assert_eq!(mime_from_extension("voice.m4a"), "audio/mp4");
        assert_eq!(mime_from_extension("notes.txt"), "text/plain");
        assert_eq!(mime_from_extension("archive.tar.zst"), "application/octet-stream");
        assert_eq!(mime_from_extension("png"), "application/octet-stream", "a name, not an extension");
    }

    #[test]
    fn urls_lose_the_sentence_around_them_and_keep_their_own_brackets() {
        assert_eq!(extract_urls("see https://example.org/a, https://example.org/b."), ["https://example.org/a", "https://example.org/b"]);
        assert_eq!(
            extract_urls("https://en.wikipedia.org/wiki/Rust_(programming_language)"),
            ["https://en.wikipedia.org/wiki/Rust_(programming_language)"],
        );
        assert_eq!(
            extract_urls("(read https://en.wikipedia.org/wiki/Rust_(programming_language))"),
            ["https://en.wikipedia.org/wiki/Rust_(programming_language)"],
        );
        assert_eq!(extract_urls("(https://example.org/page)"), ["https://example.org/page"]);
        assert_eq!(extract_urls("is it https://example.org/page?! <https://example.org/x>"), ["https://example.org/page", "https://example.org/x"]);
        assert_eq!(extract_urls("`https://example.org/code` \"https://example.org/q\""), ["https://example.org/code", "https://example.org/q"]);
        assert_eq!(extract_urls("https://example.org/?q=a&b=[1]"), ["https://example.org/?q=a&b=[1]"]);
        assert!(extract_urls("no links, not even http://x").is_empty());
        assert_eq!(extract_urls(&"https://example.org/x ".repeat(9)).len(), 5);
    }
}
