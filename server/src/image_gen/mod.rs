//! Executes server-side image generation and editing across connected subscription providers
//! (ChatGPT Image via `codex-auth` and Google Nano Banana via `antigravity-auth`).
use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::{
    provider::{
        ProviderGeneratedImage, ProviderImageInput, ProviderImageOutput, ProviderImageRequest,
        ProviderRegistry,
    },
    store::{ImageGenerationMode, ImageGenerationSettings, Store},
    Error, Result,
};

pub const CODEX_PROVIDER_ID: &str = "dev.cursorbyok.providers.codex-auth";
pub const CODEX_CHANNEL_ID: &str = "codex";
pub const ANTIGRAVITY_PROVIDER_ID: &str = "dev.cursorbyok.providers.antigravity-auth";
pub const ANTIGRAVITY_CHANNEL_ID: &str = "antigravity";

const MAX_REFERENCE_IMAGE_BYTES: usize = 20 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageGenerationStatus {
    pub mode: ImageGenerationMode,
    pub codex_model: String,
    pub antigravity_model: String,
    pub codex_ready: bool,
    pub antigravity_ready: bool,
}

#[derive(Clone, Debug)]
pub struct CursorImageArgs {
    pub description: String,
    pub filename: Option<String>,
    pub reference_image_paths: Vec<String>,
    pub aspect_ratio: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CursorImageResult {
    pub file_path: String,
    pub image_data: String,
    pub model: String,
    pub revised_prompt: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageBackend {
    Codex,
    Antigravity,
}

#[derive(Clone)]
pub struct ImageGenerator {
    inner: Option<ManagedImageGenerator>,
}

#[derive(Clone)]
struct ManagedImageGenerator {
    store: Store,
    providers: ProviderRegistry,
}

impl ImageGenerator {
    pub fn disabled() -> Self {
        Self { inner: None }
    }

    pub fn managed(store: Store, providers: ProviderRegistry) -> Self {
        Self {
            inner: Some(ManagedImageGenerator { store, providers }),
        }
    }

    pub async fn status(&self) -> Result<ImageGenerationStatus> {
        let Some(inner) = &self.inner else {
            return Ok(ImageGenerationStatus {
                mode: ImageGenerationMode::Off,
                codex_model: crate::store::DEFAULT_CODEX_IMAGE_MODEL.to_owned(),
                antigravity_model: crate::store::DEFAULT_ANTIGRAVITY_IMAGE_MODEL.to_owned(),
                codex_ready: false,
                antigravity_ready: false,
            });
        };
        let settings = inner.store.image_generation_settings().await?;
        let codex_ready = inner
            .providers
            .has_ready_resource(CODEX_PROVIDER_ID, CODEX_CHANNEL_ID)
            .await;
        let antigravity_ready = inner
            .providers
            .has_ready_resource(ANTIGRAVITY_PROVIDER_ID, ANTIGRAVITY_CHANNEL_ID)
            .await;
        Ok(ImageGenerationStatus {
            mode: settings.mode,
            codex_model: settings.codex_model,
            antigravity_model: settings.antigravity_model,
            codex_ready,
            antigravity_ready,
        })
    }

    pub async fn is_available(&self) -> bool {
        let Ok(status) = self.status().await else {
            return false;
        };
        match status.mode {
            ImageGenerationMode::Off => false,
            ImageGenerationMode::Codex => status.codex_ready,
            ImageGenerationMode::Antigravity => status.antigravity_ready,
            ImageGenerationMode::Auto => status.codex_ready || status.antigravity_ready,
        }
    }

    pub async fn generate(
        &self,
        request: ProviderImageRequest,
        cancellation: CancellationToken,
    ) -> Result<ProviderImageOutput> {
        let Some(inner) = &self.inner else {
            return Err(Error::Provider(
                "Image generation is not available in this server instance".into(),
            ));
        };
        if request.prompt.trim().is_empty() && request.reference_images.is_empty() {
            return Err(Error::Config(
                "image generation prompt cannot be empty".into(),
            ));
        }

        let settings = inner.store.image_generation_settings().await?;
        let explicit_backend = request.model.as_deref().and_then(backend_for_model);
        let plan = build_dispatch_plan(&inner.providers, &settings, explicit_backend).await?;

        let mut last_error: Option<Error> = None;
        for (backend, default_model) in plan {
            let model = match (&request.model, explicit_backend) {
                (Some(explicit), Some(target)) if target == backend => Some(explicit.clone()),
                _ => Some(default_model),
            };
            let backend_request = ProviderImageRequest {
                model,
                ..request.clone()
            };
            let (provider_id, channel_id) = provider_target(backend);
            match inner
                .providers
                .generate_image(
                    provider_id,
                    channel_id,
                    &backend_request,
                    cancellation.clone(),
                )
                .await
            {
                Ok(output) => return Ok(output),
                Err(error) => {
                    tracing::warn!(
                        ?backend,
                        %error,
                        "image generation backend failed"
                    );
                    last_error = Some(error);
                }
            }
        }

        Err(last_error.unwrap_or_else(|| {
            Error::Provider(
                "No connected ChatGPT (Codex) or Google Antigravity account is ready for image generation"
                    .into(),
            )
        }))
    }

    pub async fn execute_cursor_tool(
        &self,
        workspace_root: Option<&Path>,
        args: CursorImageArgs,
        cancellation: CancellationToken,
    ) -> Result<CursorImageResult> {
        let mut reference_images = Vec::with_capacity(args.reference_image_paths.len());
        for raw_path in &args.reference_image_paths {
            let trimmed = raw_path.trim();
            if trimmed.is_empty() {
                continue;
            }
            reference_images.push(read_reference_image(trimmed, workspace_root)?);
        }

        let output = self
            .generate(
                ProviderImageRequest {
                    prompt: args.description,
                    model: None,
                    aspect_ratio: args.aspect_ratio,
                    size: None,
                    quality: None,
                    background: None,
                    n: Some(1),
                    reference_images,
                },
                cancellation,
            )
            .await?;

        let first = output
            .images
            .into_iter()
            .next()
            .ok_or_else(|| Error::Provider("image generator returned no image".into()))?;

        let file_path = write_generated_image(&first, args.filename.as_deref(), workspace_root)?;
        Ok(CursorImageResult {
            file_path,
            image_data: first.data_base64,
            model: output.model,
            revised_prompt: first.revised_prompt,
        })
    }
}

pub fn backend_for_model(model: &str) -> Option<ImageBackend> {
    let lower = model.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "auto" || lower == "default" {
        return None;
    }
    if lower.starts_with("gpt-image")
        || lower.starts_with("chatgpt-image")
        || lower.starts_with("dall-e")
        || lower == "codex-image"
    {
        return Some(ImageBackend::Codex);
    }
    if lower.starts_with("gemini-nano-banana")
        || lower.starts_with("nano-banana")
        || lower.starts_with("google-banana")
        || lower == "banana"
        || (lower.starts_with("gemini-") && lower.contains("image"))
        || lower.starts_with("imagen")
    {
        return Some(ImageBackend::Antigravity);
    }
    None
}

fn provider_target(backend: ImageBackend) -> (&'static str, &'static str) {
    match backend {
        ImageBackend::Codex => (CODEX_PROVIDER_ID, CODEX_CHANNEL_ID),
        ImageBackend::Antigravity => (ANTIGRAVITY_PROVIDER_ID, ANTIGRAVITY_CHANNEL_ID),
    }
}

async fn build_dispatch_plan(
    providers: &ProviderRegistry,
    settings: &ImageGenerationSettings,
    explicit_backend: Option<ImageBackend>,
) -> Result<Vec<(ImageBackend, String)>> {
    if let Some(backend) = explicit_backend {
        let model = match backend {
            ImageBackend::Codex => settings.codex_model.clone(),
            ImageBackend::Antigravity => settings.antigravity_model.clone(),
        };
        return Ok(vec![(backend, model)]);
    }

    match settings.mode {
        ImageGenerationMode::Off => Err(Error::Provider(
            "Image generation is disabled in Keybridge settings".into(),
        )),
        ImageGenerationMode::Codex => Ok(vec![(ImageBackend::Codex, settings.codex_model.clone())]),
        ImageGenerationMode::Antigravity => Ok(vec![(
            ImageBackend::Antigravity,
            settings.antigravity_model.clone(),
        )]),
        ImageGenerationMode::Auto => {
            let codex_ready = providers
                .has_ready_resource(CODEX_PROVIDER_ID, CODEX_CHANNEL_ID)
                .await;
            let antigravity_ready = providers
                .has_ready_resource(ANTIGRAVITY_PROVIDER_ID, ANTIGRAVITY_CHANNEL_ID)
                .await;
            let mut plan = Vec::new();
            if codex_ready {
                plan.push((ImageBackend::Codex, settings.codex_model.clone()));
            }
            if antigravity_ready {
                plan.push((
                    ImageBackend::Antigravity,
                    settings.antigravity_model.clone(),
                ));
            }
            if plan.is_empty() {
                return Err(Error::Provider(
                    "Connect a ChatGPT (Codex) or Google Antigravity account in Keybridge to generate images"
                        .into(),
                ));
            }
            Ok(plan)
        }
    }
}

fn read_reference_image(
    raw_path: &str,
    workspace_root: Option<&Path>,
) -> Result<ProviderImageInput> {
    let candidate = PathBuf::from(raw_path);
    let resolved = if candidate.is_absolute() {
        candidate
    } else if let Some(root) = workspace_root {
        root.join(candidate)
    } else {
        candidate
    };
    let bytes = std::fs::read(&resolved).map_err(|error| {
        Error::Config(format!(
            "could not read reference image '{}': {error}",
            resolved.display()
        ))
    })?;
    if bytes.is_empty() {
        return Err(Error::Config(format!(
            "reference image '{}' is empty",
            resolved.display()
        )));
    }
    if bytes.len() > MAX_REFERENCE_IMAGE_BYTES {
        return Err(Error::Config(format!(
            "reference image '{}' exceeds 20 MiB limit",
            resolved.display()
        )));
    }
    let media_type = sniff_image_media_type(&bytes, &resolved);
    Ok(ProviderImageInput {
        media_type: media_type.to_owned(),
        data_base64: STANDARD.encode(bytes),
    })
}

fn sniff_image_media_type(bytes: &[u8], path: &Path) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg";
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return "image/gif";
    }
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => "image/png",
    }
}

fn extension_for_media_type(media_type: &str) -> &'static str {
    match media_type.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "png",
    }
}

fn write_generated_image(
    image: &ProviderGeneratedImage,
    requested_filename: Option<&str>,
    workspace_root: Option<&Path>,
) -> Result<String> {
    let bytes = STANDARD
        .decode(image.data_base64.trim())
        .map_err(|error| Error::Provider(format!("invalid base64 image data: {error}")))?;
    let ext = extension_for_media_type(&image.media_type);
    let target = match requested_filename
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        Some(name) => {
            let path = PathBuf::from(name);
            if path.is_absolute() {
                path
            } else if let Some(root) = workspace_root {
                root.join(path)
            } else {
                std::env::temp_dir()
                    .join("keybridge-generated-images")
                    .join(path)
            }
        }
        None => {
            let stamp = crate::store::now_ms();
            let filename = format!("image-{stamp}.{ext}");
            if let Some(root) = workspace_root {
                root.join(".cursor").join("generated-images").join(filename)
            } else {
                std::env::temp_dir()
                    .join("keybridge-generated-images")
                    .join(filename)
            }
        }
    };
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            Error::Config(format!(
                "could not create directory for '{}': {error}",
                target.display()
            ))
        })?;
    }
    std::fs::write(&target, bytes).map_err(|error| {
        Error::Config(format!(
            "could not save generated image to '{}': {error}",
            target.display()
        ))
    })?;
    Ok(target.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_explicit_model_names_to_matching_subscription_backend() {
        assert_eq!(backend_for_model("gpt-image-2"), Some(ImageBackend::Codex));
        assert_eq!(
            backend_for_model("gpt-image-1.5"),
            Some(ImageBackend::Codex)
        );
        assert_eq!(
            backend_for_model("chatgpt-image"),
            Some(ImageBackend::Codex)
        );
        assert_eq!(backend_for_model("dall-e-3"), Some(ImageBackend::Codex));
        assert_eq!(
            backend_for_model("gemini-nano-banana-3"),
            Some(ImageBackend::Antigravity)
        );
        assert_eq!(
            backend_for_model("nano-banana-3"),
            Some(ImageBackend::Antigravity)
        );
        assert_eq!(
            backend_for_model("gemini-nano-banana-2.1"),
            Some(ImageBackend::Antigravity)
        );
        assert_eq!(
            backend_for_model("nano-banana"),
            Some(ImageBackend::Antigravity)
        );
        assert_eq!(
            backend_for_model("gemini-3.1-flash-image"),
            Some(ImageBackend::Antigravity)
        );
        assert_eq!(
            backend_for_model("gemini-3.1-flash-lite-image"),
            Some(ImageBackend::Antigravity)
        );
        assert_eq!(
            backend_for_model("gemini-3-pro-image"),
            Some(ImageBackend::Antigravity)
        );
        assert_eq!(backend_for_model("auto"), None);
        assert_eq!(backend_for_model("default"), None);
    }

    #[test]
    fn saves_generated_image_under_workspace_or_requested_path() {
        let dir = std::env::temp_dir().join(format!("keybridge-img-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = ProviderGeneratedImage {
            media_type: "image/png".into(),
            data_base64: STANDARD.encode(b"\x89PNG\r\n\x1a\nhello"),
            revised_prompt: None,
        };
        let saved = write_generated_image(&img, Some("assets/out.png"), Some(&dir)).unwrap();
        assert_eq!(PathBuf::from(&saved), dir.join("assets").join("out.png"));
        assert_eq!(std::fs::read(&saved).unwrap(), b"\x89PNG\r\n\x1a\nhello");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
