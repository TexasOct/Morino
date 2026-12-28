//! Worker-local occurrence custody. Equal payloads remain independent occurrences.
use std::{
    cell::RefCell,
    collections::HashMap,
    fs::OpenOptions,
    path::PathBuf,
    sync::{Arc, mpsc::Receiver},
};

use morino_api::{SessionKey, workspace::drafts::WorkspaceDraftAttachment};
use morino_domain::{
    ConversationDrafts,
    session::{DraftMode, PromptFile, PromptImage, prompt::PromptInputPolicy},
};
use morino_plugin_sdk::i18n::message::{UiText, UiValue};
use morino_ui_text::image::Resolution;

#[derive(Clone, Debug, PartialEq)]
pub enum AttachmentContent {
    Image(PromptImage),
    Text(PromptFile),
    Loading,
    Failed(UiText),
}
#[derive(Clone, Debug, PartialEq)]
pub struct AttachmentView {
    pub occurrence: u64,
    pub name: String,
    pub mime_type: String,
    pub encoded_bytes: usize,
    pub content: AttachmentContent,
    pub preview: Option<Arc<[u8]>>,
    pub thumbnail: Option<Arc<str>>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RemoveAttachment {
    pub key: SessionKey,
    pub slot: DraftMode,
    pub binding: u64,
    pub restoration: u64,
    pub occurrence: u64,
}
#[derive(Clone, PartialEq, Eq)]
pub struct ImportAttachments {
    pub key: SessionKey,
    pub slot: DraftMode,
    pub binding: u64,
    pub restoration: u64,
    pub sources: Vec<AttachmentSource>,
}
#[derive(Clone, PartialEq, Eq)]
pub enum AttachmentSource {
    Path(PathBuf),
    ClipboardImage(String),
    EncodedFile { name: String, base64: String },
}
type PreviewCache = HashMap<u64, (Arc<[u8]>, Option<Arc<str>>)>;

#[derive(Default)]
pub(super) struct Attachments {
    next: u64,
    previews: RefCell<PreviewCache>,
    prompt: Vec<u64>,
    steer: Vec<u64>,
    follow_up: Vec<u64>,
    prompt_files: Vec<u64>,
    steer_files: Vec<u64>,
    follow_up_files: Vec<u64>,
}
impl Attachments {
    pub(super) fn allocate(&mut self) -> u64 {
        self.next = self
            .next
            .checked_add(1)
            .expect("attachment occurrence exhausted");
        self.next
    }
    pub(super) fn ids(&self, slot: DraftMode) -> &[u64] {
        match slot {
            DraftMode::Prompt => &self.prompt,
            DraftMode::Steer => &self.steer,
            DraftMode::FollowUp => &self.follow_up,
        }
    }
    fn ids_mut(&mut self, slot: DraftMode) -> &mut Vec<u64> {
        match slot {
            DraftMode::Prompt => &mut self.prompt,
            DraftMode::Steer => &mut self.steer,
            DraftMode::FollowUp => &mut self.follow_up,
        }
    }
    pub(super) fn file_ids(&self, slot: DraftMode) -> &[u64] {
        match slot {
            DraftMode::Prompt => &self.prompt_files,
            DraftMode::Steer => &self.steer_files,
            DraftMode::FollowUp => &self.follow_up_files,
        }
    }
    fn file_ids_mut(&mut self, slot: DraftMode) -> &mut Vec<u64> {
        match slot {
            DraftMode::Prompt => &mut self.prompt_files,
            DraftMode::Steer => &mut self.steer_files,
            DraftMode::FollowUp => &mut self.follow_up_files,
        }
    }
    pub(super) fn hydrate(&mut self, drafts: &ConversationDrafts) {
        self.previews.borrow_mut().clear();
        for slot in [DraftMode::Prompt, DraftMode::Steer, DraftMode::FollowUp] {
            self.ids_mut(slot).clear();
            self.file_ids_mut(slot).clear();
            self.append(slot, drafts.draft_images(slot).len());
            for _ in drafts.draft_files(slot) {
                let id = self.allocate();
                self.file_ids_mut(slot).push(id);
            }
        }
    }
    pub(super) fn append(&mut self, slot: DraftMode, count: usize) {
        for _ in 0..count {
            let id = self.allocate();
            self.ids_mut(slot).push(id);
        }
    }
    pub(super) fn add(
        &mut self,
        drafts: &mut ConversationDrafts,
        slot: DraftMode,
        id: u64,
        content: AttachmentContent,
    ) {
        match content {
            AttachmentContent::Image(image) => {
                let mut images = drafts.draft_images(slot).to_vec();
                images.push(image);
                drafts.set_draft_images(slot, images);
                self.ids_mut(slot).push(id);
            }
            AttachmentContent::Text(file) => {
                let mut files = drafts.draft_files(slot).to_vec();
                files.push(file);
                drafts.set_draft_files(slot, files);
                self.file_ids_mut(slot).push(id);
            }
            _ => unreachable!("only loaded content can enter durable drafts"),
        }
    }
    pub(super) fn settle(&mut self, source: DraftMode) {
        let mut moved = std::mem::take(self.ids_mut(source));
        moved.append(&mut self.prompt);
        self.prompt = moved;
        let mut moved = std::mem::take(self.file_ids_mut(source));
        moved.append(&mut self.prompt_files);
        self.prompt_files = moved;
    }
    pub(super) fn remove(
        &mut self,
        drafts: &mut ConversationDrafts,
        slot: DraftMode,
        occurrence: u64,
    ) -> bool {
        if let Some(index) = self.ids(slot).iter().position(|id| *id == occurrence) {
            let mut images = drafts.draft_images(slot).to_vec();
            images.remove(index);
            self.previews.borrow_mut().remove(&occurrence);
            self.ids_mut(slot).remove(index);
            drafts.set_draft_images(slot, images);
            return true;
        }
        if let Some(index) = self.file_ids(slot).iter().position(|id| *id == occurrence) {
            let mut files = drafts.draft_files(slot).to_vec();
            files.remove(index);
            self.file_ids_mut(slot).remove(index);
            drafts.set_draft_files(slot, files);
            return true;
        }
        false
    }
    pub(super) fn views(
        &self,
        slot: DraftMode,
        drafts: &ConversationDrafts,
    ) -> Vec<AttachmentView> {
        assert_eq!(self.ids(slot).len(), drafts.draft_images(slot).len());
        let mut views: Vec<_> = self
            .ids(slot)
            .iter()
            .zip(drafts.draft_images(slot))
            .map(|(id, image)| AttachmentView {
                occurrence: *id,
                name: image.display_name.clone().unwrap_or_else(|| "Image".into()),
                mime_type: image.mime_type.clone(),
                encoded_bytes: image.data.len(),
                content: AttachmentContent::Image(image.clone()),
                preview: {
                    use base64::Engine as _;
                    let mut cache = self.previews.borrow_mut();
                    if !cache.contains_key(id)
                        && image.data.len() <= MAX_BYTES
                        && let Ok(bytes) =
                            base64::engine::general_purpose::STANDARD.decode(image.data.as_ref())
                    {
                        let thumbnail = thumbnail(&bytes);
                        cache.insert(*id, (bytes.into(), thumbnail));
                    }
                    cache.get(id).map(|(bytes, _)| bytes.clone())
                },
                thumbnail: self
                    .previews
                    .borrow()
                    .get(id)
                    .and_then(|(_, thumbnail)| thumbnail.clone()),
            })
            .collect();
        assert_eq!(self.file_ids(slot).len(), drafts.draft_files(slot).len());
        views.extend(
            self.file_ids(slot)
                .iter()
                .zip(drafts.draft_files(slot))
                .map(|(id, file)| AttachmentView {
                    occurrence: *id,
                    name: file.name.clone(),
                    mime_type: "text/plain; charset=utf-8".into(),
                    encoded_bytes: file.text.len(),
                    content: AttachmentContent::Text(file.clone()),
                    preview: None,
                    thumbnail: None,
                }),
        );
        views
    }
}

pub(super) struct ImportJob {
    pub id: u64,
    pub slot: DraftMode,
    pub policy: Option<PromptInputPolicy>,
    pub discovery_required: bool,
    pub name: String,
    pub receiver: Option<Receiver<Result<AttachmentContent, UiText>>>,
    pub error: Option<UiText>,
}
impl ImportJob {
    pub fn view(&self) -> AttachmentView {
        AttachmentView {
            occurrence: self.id,
            name: self.name.clone(),
            mime_type: String::new(),
            encoded_bytes: 0,
            content: self
                .error
                .clone()
                .map(AttachmentContent::Failed)
                .unwrap_or(AttachmentContent::Loading),
            preview: None,
            thumbnail: None,
        }
    }
}

pub const MAX_COMPOSER_ATTACHMENTS: usize = 16;
pub(super) const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
pub(super) fn name(source: &AttachmentSource) -> String {
    match source {
        AttachmentSource::Path(path) => path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("File")
            .chars()
            .filter(|ch| !ch.is_control())
            .take(128)
            .collect(),
        AttachmentSource::ClipboardImage(_) => "Clipboard image".into(),
        AttachmentSource::EncodedFile { name, .. } => {
            let cleaned: String = name
                .chars()
                .filter(|ch| !ch.is_control())
                .take(128)
                .collect();
            if cleaned.is_empty() {
                "File".into()
            } else {
                cleaned
            }
        }
    }
}
/// Read a selected local image through the same bounded decoder as the session composer.
/// Import one clipboard or file-picker source using the session composer's bounded decoder.
/// Call from an IO worker, not the view thread.
pub fn load_workspace_attachment(
    source: AttachmentSource,
) -> Result<WorkspaceDraftAttachment, UiText> {
    Ok(match load(source)? {
        AttachmentContent::Image(image) => WorkspaceDraftAttachment::Image {
            mime_type: image.mime_type,
            data: image.data.to_string(),
            display_name: image.display_name,
        },
        AttachmentContent::Text(file) => WorkspaceDraftAttachment::TextFile {
            name: file.name,
            text: file.text.to_string(),
        },
        AttachmentContent::Loading | AttachmentContent::Failed(_) => {
            unreachable!("loader returns only decoded content")
        }
    })
}

pub(super) fn load(source: AttachmentSource) -> Result<AttachmentContent, UiText> {
    use std::io::Read as _;

    use base64::Engine as _;
    let label = name(&source);
    let clipboard = matches!(source, AttachmentSource::ClipboardImage(_));
    let mut bytes = match source {
        AttachmentSource::Path(path) => {
            // Reject symlinks/devices/FIFOs before open; O_NONBLOCK and O_NOFOLLOW
            // close the replacement race on Unix. Recheck the opened descriptor.
            let metadata = std::fs::symlink_metadata(&path).map_err(|_| {
                UiText::from_ref(crate::i18n::SessionsMessage::ComposerAttachmentReadFailed)
            })?;
            if !metadata.is_file() {
                return Err(UiText::from_ref(
                    crate::i18n::SessionsMessage::ComposerAttachmentRegularFile,
                ));
            }
            if metadata.len() > MAX_FILE_BYTES as u64 {
                return Err(UiText::from_ref(
                    crate::i18n::SessionsMessage::ComposerAttachmentFileLimit,
                ));
            }
            let mut options = OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
            }
            let file = options.open(path).map_err(|_| {
                UiText::from_ref(crate::i18n::SessionsMessage::ComposerAttachmentReadFailed)
            })?;
            let metadata = file.metadata().map_err(|_| {
                UiText::from_ref(crate::i18n::SessionsMessage::ComposerAttachmentReadFailed)
            })?;
            if !metadata.is_file() {
                return Err(UiText::from_ref(
                    crate::i18n::SessionsMessage::ComposerAttachmentRegularFile,
                ));
            }
            if metadata.len() > MAX_FILE_BYTES as u64 {
                return Err(UiText::from_ref(
                    crate::i18n::SessionsMessage::ComposerAttachmentFileLimit,
                ));
            }
            let mut bytes = Vec::new();
            file.take((MAX_FILE_BYTES + 1) as u64)
                .read_to_end(&mut bytes)
                .map_err(|_| {
                    UiText::from_ref(crate::i18n::SessionsMessage::ComposerAttachmentReadFailed)
                })?;
            if bytes.len() > MAX_FILE_BYTES {
                return Err(UiText::from_ref(
                    crate::i18n::SessionsMessage::ComposerAttachmentFileLimit,
                ));
            }
            bytes
        }
        AttachmentSource::ClipboardImage(uri) => {
            if uri.len() > MAX_FILE_BYTES * 4 / 3 + 256 {
                return Err(UiText::from_ref(
                    crate::i18n::SessionsMessage::ComposerAttachmentFileLimit,
                ));
            }
            let (_, data) = uri.split_once(";base64,").ok_or_else(|| {
                UiText::from_ref(crate::i18n::SessionsMessage::ComposerAttachmentClipboardEncoding)
            })?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|_| {
                    UiText::from_ref(
                        crate::i18n::SessionsMessage::ComposerAttachmentClipboardEncoding,
                    )
                })?;
            // The URI preflight includes header/padding allowance; only the
            // decoded length proves the same per-source bound as path imports.
            if bytes.len() > MAX_FILE_BYTES {
                return Err(UiText::from_ref(
                    crate::i18n::SessionsMessage::ComposerAttachmentFileLimit,
                ));
            }
            bytes
        }
        AttachmentSource::EncodedFile { base64, .. } => {
            if base64.len() > MAX_FILE_BYTES * 4 / 3 + 256 {
                return Err(UiText::from_ref(
                    crate::i18n::SessionsMessage::ComposerAttachmentFileLimit,
                ));
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&base64)
                .map_err(|_| {
                    UiText::from_ref(crate::i18n::SessionsMessage::ComposerAttachmentReadFailed)
                })?;
            if bytes.len() > MAX_FILE_BYTES {
                return Err(UiText::from_ref(
                    crate::i18n::SessionsMessage::ComposerAttachmentFileLimit,
                ));
            }
            bytes
        }
    };
    // Native paste snapshots original bytes only. TIFF/BMP normalization uses
    // the existing bounded raster decoder on this worker, never AppKit/UI IO.
    if clipboard
        && (bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") || bytes.starts_with(b"BM"))
    {
        use image::ImageEncoder as _;
        let raster =
            morino_ui_text::image::prepare(&bytes, Resolution::Full).map_err(|reason| {
                UiText::from_ref(crate::i18n::SessionsMessage::ComposerAttachmentImageDecodeFailed)
                    .with_arg("reason", UiValue::Text(reason))
            })?;
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(
                raster.pixels(),
                raster.width(),
                raster.height(),
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|_| {
                UiText::from_ref(crate::i18n::SessionsMessage::ComposerAttachmentClipboardEncoding)
            })?;
        if png.len() > MAX_FILE_BYTES {
            return Err(UiText::from_ref(
                crate::i18n::SessionsMessage::ComposerAttachmentFileLimit,
            ));
        }
        bytes = png;
    }
    let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    };
    if let Some(mime) = mime {
        // Bounded image decoder verifies dimensions/content off the native thread.
        morino_ui_text::image::prepare(&bytes, Resolution::Thumbnail).map_err(|reason| {
            UiText::from_ref(crate::i18n::SessionsMessage::ComposerAttachmentImageDecodeFailed)
                .with_arg("reason", UiValue::Text(reason))
        })?;
        return Ok(AttachmentContent::Image(PromptImage {
            mime_type: mime.into(),
            data: base64::engine::general_purpose::STANDARD
                .encode(bytes)
                .into(),
            display_name: Some(label),
        }));
    }
    if clipboard {
        return Err(UiText::from_ref(
            crate::i18n::SessionsMessage::ComposerAttachmentClipboardUnsupported,
        ));
    }
    if bytes.starts_with(b"%PDF-")
        || bytes
            .iter()
            .any(|byte| *byte < 0x20 && !matches!(*byte, b'\n' | b'\r' | b'\t'))
    {
        return Err(UiText::from_ref(
            crate::i18n::SessionsMessage::ComposerAttachmentBinaryUnsupported,
        ));
    }
    let text = String::from_utf8(bytes).map_err(|_| {
        UiText::from_ref(crate::i18n::SessionsMessage::ComposerAttachmentTextEncoding)
    })?;
    Ok(AttachmentContent::Text(PromptFile {
        name: label,
        text: Arc::from(text),
    }))
}

/// JSON string escaping makes embedded delimiters and untrusted names unambiguous.
pub(super) fn delivery_text(caption: &str, files: &[PromptFile]) -> String {
    morino_domain::session::prompt::prompt_delivery_text(caption, files)
}

// Native image receives only freshly encoded, bounded, oriented static PNG.
// Both decode and encode run on the session worker, never the UI callback.
fn thumbnail(bytes: &[u8]) -> Option<Arc<str>> {
    use base64::Engine as _;
    use image::ImageEncoder as _;
    let image = morino_ui_text::image::prepare(bytes, Resolution::Thumbnail).ok()?;
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            image.pixels(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgba8,
        )
        .ok()?;
    Some(
        format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(png)
        )
        .into(),
    )
}

#[cfg(test)]
mod tests {
    use morino_plugin_sdk::i18n::I18n;
    use morino_ui_text::image::Resolution;

    use super::*;
    #[test]
    fn bounded_worker_read_refuses_binary_pdf_oversize_directory_and_symlink_without_partial_import()
     {
        let directory = tempfile::tempdir().unwrap();
        for (name, bytes) in [
            ("binary", vec![0, 1]),
            ("doc.pdf", b"%PDF-1.0".to_vec()),
            ("invalid.txt", vec![0xff]),
            ("huge", vec![b'a'; MAX_FILE_BYTES + 1]),
        ] {
            let path = directory.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            assert!(load(AttachmentSource::Path(path)).is_err(), "{name}");
        }
        assert!(load(AttachmentSource::Path(directory.path().into())).is_err());
        #[cfg(unix)]
        {
            let target = directory.path().join("safe.txt");
            std::fs::write(&target, "safe").unwrap();
            let link = directory.path().join("link");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert!(load(AttachmentSource::Path(link)).is_err());
        }
        let path = directory.path().join("exact.txt");
        std::fs::write(&path, "  exact\n中文\r\n").unwrap();
        let AttachmentContent::Text(file) = load(AttachmentSource::Path(path)).unwrap() else {
            panic!()
        };
        assert_eq!(file.name, "exact.txt");
        assert_eq!(file.text.as_ref(), "  exact\n中文\r\n");
    }
    #[test]
    fn clipboard_decoded_limit_accepts_boundary_but_rejects_header_allowance_overflow() {
        use base64::Engine as _;
        use image::ImageEncoder as _;
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[255, 0, 0, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        for length in [
            MAX_FILE_BYTES - 1,
            MAX_FILE_BYTES,
            MAX_FILE_BYTES + 1,
            MAX_FILE_BYTES + 128,
        ] {
            // PNG decoders accept bytes following IEND. Keep a real, decodable
            // image so the over-limit cases cannot pass on a format error.
            let mut bytes = png.clone();
            bytes.resize(length, 0);
            let uri = format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            );
            assert!(uri.len() <= MAX_FILE_BYTES * 4 / 3 + 256);
            let result = load(AttachmentSource::ClipboardImage(uri));
            if length <= MAX_FILE_BYTES {
                assert!(
                    matches!(result, Ok(AttachmentContent::Image(_))),
                    "{length}: {result:?}"
                );
            } else {
                assert_eq!(
                    result,
                    Err(UiText::from_ref(
                        crate::i18n::SessionsMessage::ComposerAttachmentFileLimit
                    )),
                    "{length}"
                );
            }
        }
    }
    #[test]
    fn import_errors_retain_typed_reasons_for_current_locale() {
        use morino_domain::settings::locale::SupportedLocale;
        let error = load(AttachmentSource::ClipboardImage("invalid".into())).unwrap_err();
        assert_eq!(
            error,
            UiText::from_ref(crate::i18n::SessionsMessage::ComposerAttachmentClipboardEncoding)
        );
        let mut i18n = I18n::new(SupportedLocale::EnUs);
        assert!(i18n.render(&error).contains("encoding"));
        i18n.set_locale(SupportedLocale::ZhCn);
        assert!(i18n.render(&error).contains("编码"));
        assert!(i18n.diagnostics().is_empty());
    }
    #[test]
    fn workspace_import_freezes_utf8_and_rejects_binary_through_the_shared_decoder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("my 中.txt");
        std::fs::write(&path, "line one\nline two").unwrap();
        let attachment = load_workspace_attachment(AttachmentSource::Path(path.clone())).unwrap();
        std::fs::write(&path, b"binary\0").unwrap();
        assert!(
            matches!(attachment, WorkspaceDraftAttachment::TextFile { name, text }
            if name == "my 中.txt" && text == "line one\nline two")
        );
        assert!(load_workspace_attachment(AttachmentSource::Path(path)).is_err());
    }

    #[test]
    fn clipboard_bmp_normalizes_on_bounded_worker_without_losing_pixels() {
        use base64::Engine as _;
        let mut bmp = vec![
            b'B', b'M', 58, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0,
            1, 0, 24, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        bmp.extend_from_slice(&[0, 0, 255, 0]);
        let uri = format!(
            "data:image/bmp;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bmp)
        );
        let AttachmentContent::Image(image) = load(AttachmentSource::ClipboardImage(uri)).unwrap()
        else {
            panic!("expected image");
        };
        assert_eq!(image.mime_type, "image/png");
        let png = base64::engine::general_purpose::STANDARD
            .decode(image.data.as_ref())
            .unwrap();
        let raster = morino_ui_text::image::prepare(&png, Resolution::Full).unwrap();
        assert_eq!(raster.pixels(), [255, 0, 0, 255]);
    }
    #[test]
    fn image_keeps_original_encoded_bytes_and_real_static_thumbnail() {
        use base64::Engine as _;
        use image::ImageEncoder as _;
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&[255, 0, 0, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let content = load(AttachmentSource::ClipboardImage(format!(
            "data:image/png;base64,{encoded}"
        )))
        .unwrap();
        let AttachmentContent::Image(image) = content.clone() else {
            panic!()
        };
        assert_eq!(image.data.as_ref(), encoded);
        let mut drafts = ConversationDrafts::default();
        let mut attachments = Attachments::default();
        let id = attachments.allocate();
        attachments.add(&mut drafts, DraftMode::Prompt, id, content);
        let view = attachments.views(DraftMode::Prompt, &drafts).remove(0);
        assert_eq!(view.preview.as_deref().unwrap(), bytes);
        assert!(
            view.thumbnail
                .unwrap()
                .starts_with("data:image/png;base64,")
        );
    }

    #[test]
    fn encoded_file_accepts_images_and_utf8_text_with_sanitized_names_and_enforces_limits() {
        use base64::Engine as _;
        use image::ImageEncoder as _;

        // Valid PNG image
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[0, 128, 255, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        let AttachmentContent::Image(image) = load(AttachmentSource::EncodedFile {
            name: "photo\n1.png".into(),
            base64: png_b64,
        })
        .unwrap() else {
            panic!("expected image");
        };
        assert_eq!(image.mime_type, "image/png");
        assert_eq!(image.display_name.as_deref(), Some("photo1.png"));
        assert!(
            thumbnail(&png)
                .unwrap()
                .starts_with("data:image/png;base64,")
        );

        // Valid UTF-8 text file
        let text_b64 = base64::engine::general_purpose::STANDARD.encode("hello\n世界");
        let AttachmentContent::Text(file) = load(AttachmentSource::EncodedFile {
            name: "notes.txt".into(),
            base64: text_b64,
        })
        .unwrap() else {
            panic!("expected text");
        };
        assert_eq!(file.name, "notes.txt");
        assert_eq!(file.text.as_ref(), "hello\n世界");

        // Control-char-only name falls back to "File"
        assert_eq!(
            name(&AttachmentSource::EncodedFile {
                name: "\0\n\t".into(),
                base64: String::new(),
            }),
            "File"
        );
        assert_eq!(
            name(&AttachmentSource::EncodedFile {
                name: String::new(),
                base64: String::new(),
            }),
            "File"
        );

        // Oversize payload rejected
        let mut oversize = png;
        oversize.resize(MAX_FILE_BYTES + 1, 0);
        let oversize_b64 = base64::engine::general_purpose::STANDARD.encode(&oversize);
        assert_eq!(
            load(AttachmentSource::EncodedFile {
                name: "big.png".into(),
                base64: oversize_b64,
            }),
            Err(UiText::from_ref(
                crate::i18n::SessionsMessage::ComposerAttachmentFileLimit
            ))
        );

        // Binary / PDF / invalid UTF-8 rejected
        assert_eq!(
            load(AttachmentSource::EncodedFile {
                name: "doc.pdf".into(),
                base64: base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.7"),
            }),
            Err(UiText::from_ref(
                crate::i18n::SessionsMessage::ComposerAttachmentBinaryUnsupported
            ))
        );
        assert_eq!(
            load(AttachmentSource::EncodedFile {
                name: "bad.bin".into(),
                base64: base64::engine::general_purpose::STANDARD.encode([0u8, 1u8]),
            }),
            Err(UiText::from_ref(
                crate::i18n::SessionsMessage::ComposerAttachmentBinaryUnsupported
            ))
        );
        assert_eq!(
            load(AttachmentSource::EncodedFile {
                name: "bad.txt".into(),
                base64: base64::engine::general_purpose::STANDARD.encode([0xffu8]),
            }),
            Err(UiText::from_ref(
                crate::i18n::SessionsMessage::ComposerAttachmentTextEncoding
            ))
        );
        assert_eq!(
            load(AttachmentSource::EncodedFile {
                name: "bad-b64.txt".into(),
                base64: "!!!not-base64!!!".into(),
            }),
            Err(UiText::from_ref(
                crate::i18n::SessionsMessage::ComposerAttachmentReadFailed
            ))
        );
    }
}
