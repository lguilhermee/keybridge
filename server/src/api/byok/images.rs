//! OpenAI-compatible image generation and editing endpoints (`/byok/v1/images/generations`
//! and `/byok/v1/images/edits`), backed by Keybridge's subscription image providers
//! (ChatGPT Image via Codex and Google Nano Banana via Antigravity).
use axum::{
    body::Bytes,
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    image_gen::ImageGenerator,
    provider::{ProviderImageInput, ProviderImageRequest},
    store::now_ms,
    Error,
};

use super::{api_error, authorized, ApiState};

#[derive(Deserialize)]
pub(super) struct ImageGenerationBody {
    prompt: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    aspect_ratio: Option<String>,
    #[serde(default)]
    quality: Option<String>,
    #[serde(default)]
    background: Option<String>,
    #[serde(default)]
    n: Option<u32>,
    #[serde(default)]
    images: Vec<ImageRefBody>,
}

#[derive(Deserialize)]
struct ImageRefBody {
    #[serde(default)]
    image_url: Option<String>,
    #[serde(default)]
    b64_json: Option<String>,
    #[serde(default)]
    media_type: Option<String>,
}

pub(super) async fn generations(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<ImageGenerationBody>,
) -> Response {
    if let Err(response) = authorized(&state, &headers).await {
        return *response;
    }
    let reference_images = match decode_json_images(&body.images) {
        Ok(images) => images,
        Err(message) => return api_error(StatusCode::BAD_REQUEST, message),
    };
    let request = ProviderImageRequest {
        prompt: body.prompt,
        model: body.model,
        aspect_ratio: body.aspect_ratio,
        size: body.size,
        quality: body.quality,
        background: body.background,
        n: body.n,
        reference_images,
    };
    execute_image_request(&state, request).await
}

pub(super) async fn edits(
    State(state): State<ApiState>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    if let Err(response) = authorized(&state, &headers).await {
        return *response;
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();

    let request = if content_type
        .to_ascii_lowercase()
        .starts_with("multipart/form-data")
    {
        match parse_multipart_edit(content_type, &raw_body) {
            Ok(request) => request,
            Err(message) => return api_error(StatusCode::BAD_REQUEST, message),
        }
    } else {
        let body: ImageGenerationBody = match serde_json::from_slice(&raw_body) {
            Ok(body) => body,
            Err(error) => {
                return api_error(StatusCode::BAD_REQUEST, format!("invalid JSON: {error}"))
            }
        };
        let reference_images = match decode_json_images(&body.images) {
            Ok(images) => images,
            Err(message) => return api_error(StatusCode::BAD_REQUEST, message),
        };
        ProviderImageRequest {
            prompt: body.prompt,
            model: body.model,
            aspect_ratio: body.aspect_ratio,
            size: body.size,
            quality: body.quality,
            background: body.background,
            n: body.n,
            reference_images,
        }
    };

    execute_image_request(&state, request).await
}

async fn execute_image_request(state: &ApiState, request: ProviderImageRequest) -> Response {
    let generator = ImageGenerator::managed(state.store.clone(), state.providers.clone());
    match generator.generate(request, CancellationToken::new()).await {
        Ok(output) => {
            let output_format = output
                .images
                .first()
                .map(|img| format_for_media_type(&img.media_type))
                .unwrap_or("png");
            let data: Vec<Value> = output
                .images
                .into_iter()
                .map(|img| {
                    let mut entry = json!({ "b64_json": img.data_base64 });
                    if let Some(revised) = img.revised_prompt {
                        entry["revised_prompt"] = Value::String(revised);
                    }
                    entry
                })
                .collect();
            (
                StatusCode::OK,
                Json(json!({
                    "created": now_ms() / 1000,
                    "model": output.model,
                    "output_format": output_format,
                    "data": data,
                })),
            )
                .into_response()
        }
        Err(Error::Config(message)) => api_error(StatusCode::BAD_REQUEST, message),
        Err(error) => api_error(StatusCode::BAD_GATEWAY, error),
    }
}

fn format_for_media_type(media_type: &str) -> &'static str {
    match media_type.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => "jpeg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "png",
    }
}

fn decode_json_images(images: &[ImageRefBody]) -> Result<Vec<ProviderImageInput>, String> {
    let mut out = Vec::with_capacity(images.len());
    for entry in images {
        if let Some(b64) = entry.b64_json.as_deref().filter(|s| !s.trim().is_empty()) {
            out.push(ProviderImageInput {
                media_type: entry
                    .media_type
                    .clone()
                    .unwrap_or_else(|| "image/png".to_owned()),
                data_base64: b64.trim().to_owned(),
            });
            continue;
        }
        if let Some(url) = entry.image_url.as_deref().filter(|s| !s.trim().is_empty()) {
            let Some((media_type, data_base64)) = parse_data_url(url) else {
                return Err(
                    "images[].image_url must be a base64 data: URL (e.g. data:image/png;base64,...)"
                        .into(),
                );
            };
            out.push(ProviderImageInput {
                media_type,
                data_base64,
            });
        }
    }
    Ok(out)
}

fn parse_data_url(url: &str) -> Option<(String, String)> {
    let rest = url.trim().strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    if !meta.to_ascii_lowercase().contains(";base64") {
        return None;
    }
    let media_type = meta
        .split(';')
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("image/png")
        .to_owned();
    Some((media_type, data.trim().to_owned()))
}

fn parse_multipart_edit(content_type: &str, body: &[u8]) -> Result<ProviderImageRequest, String> {
    let boundary = extract_boundary(content_type)
        .ok_or_else(|| "multipart/form-data request is missing boundary".to_owned())?;
    let delimiter = format!("--{boundary}");
    let delim_bytes = delimiter.as_bytes();

    let mut prompt = String::new();
    let mut model = None;
    let mut size = None;
    let mut aspect_ratio = None;
    let mut quality = None;
    let mut background = None;
    let mut n = None;
    let mut reference_images = Vec::new();

    let mut cursor = 0usize;
    while let Some(pos) = find_bytes(&body[cursor..], delim_bytes) {
        let part_start = cursor + pos + delim_bytes.len();
        if part_start + 2 <= body.len() && &body[part_start..part_start + 2] == b"--" {
            break;
        }
        let body_after_delim = if body[part_start..].starts_with(b"\r\n") {
            part_start + 2
        } else if body[part_start..].starts_with(b"\n") {
            part_start + 1
        } else {
            part_start
        };
        let next_pos = find_bytes(&body[body_after_delim..], delim_bytes)
            .map(|offset| body_after_delim + offset)
            .unwrap_or(body.len());
        let mut part = &body[body_after_delim..next_pos];
        if part.ends_with(b"\r\n") {
            part = &part[..part.len() - 2];
        } else if part.ends_with(b"\n") {
            part = &part[..part.len() - 1];
        }
        cursor = next_pos;

        let (header_bytes, payload) = if let Some(sep) = find_bytes(part, b"\r\n\r\n") {
            (&part[..sep], &part[sep + 4..])
        } else if let Some(sep) = find_bytes(part, b"\n\n") {
            (&part[..sep], &part[sep + 2..])
        } else {
            continue;
        };
        let header_str = String::from_utf8_lossy(header_bytes);
        let Some(field_name) = parse_disposition_name(&header_str) else {
            continue;
        };
        let part_content_type = header_str
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                k.trim()
                    .eq_ignore_ascii_case("content-type")
                    .then(|| v.trim().to_owned())
            })
            .unwrap_or_else(|| "image/png".to_owned());

        match field_name.as_str() {
            "prompt" => prompt = String::from_utf8_lossy(payload).trim().to_owned(),
            "model" => model = non_empty_utf8(payload),
            "size" => size = non_empty_utf8(payload),
            "aspect_ratio" => aspect_ratio = non_empty_utf8(payload),
            "quality" => quality = non_empty_utf8(payload),
            "background" => background = non_empty_utf8(payload),
            "n" => {
                n = non_empty_utf8(payload).and_then(|value| value.parse::<u32>().ok());
            }
            "image" | "image[]" | "images" | "images[]" if !payload.is_empty() => {
                reference_images.push(ProviderImageInput {
                    media_type: part_content_type,
                    data_base64: STANDARD.encode(payload),
                });
            }
            _ => {}
        }
    }

    Ok(ProviderImageRequest {
        prompt,
        model,
        aspect_ratio,
        size,
        quality,
        background,
        n,
        reference_images,
    })
}

fn non_empty_utf8(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn extract_boundary(content_type: &str) -> Option<String> {
    for part in content_type.split(';').skip(1) {
        let part = part.trim();
        if let Some((key, value)) = part.split_once('=') {
            if key.trim().eq_ignore_ascii_case("boundary") {
                let cleaned = value.trim().trim_matches('"');
                if !cleaned.is_empty() {
                    return Some(cleaned.to_owned());
                }
            }
        }
    }
    None
}

fn parse_disposition_name(headers: &str) -> Option<String> {
    for line in headers.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("content-disposition") {
            continue;
        }
        for segment in value.split(';').skip(1) {
            let segment = segment.trim();
            if let Some((k, v)) = segment.split_once('=') {
                if k.trim().eq_ignore_ascii_case("name") {
                    return Some(v.trim().trim_matches('"').to_owned());
                }
            }
        }
    }
    None
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multipart_image_edit_payload() {
        let body = concat!(
            "--BOUND\r\n",
            "Content-Disposition: form-data; name=\"prompt\"\r\n\r\n",
            "make it sunset\r\n",
            "--BOUND\r\n",
            "Content-Disposition: form-data; name=\"model\"\r\n\r\n",
            "gemini-nano-banana-2.1\r\n",
            "--BOUND\r\n",
            "Content-Disposition: form-data; name=\"image\"; filename=\"in.png\"\r\n",
            "Content-Type: image/png\r\n\r\n",
            "PNGDATA\r\n",
            "--BOUND--\r\n",
        );
        let parsed =
            parse_multipart_edit("multipart/form-data; boundary=BOUND", body.as_bytes()).unwrap();
        assert_eq!(parsed.prompt, "make it sunset");
        assert_eq!(parsed.model.as_deref(), Some("gemini-nano-banana-2.1"));
        assert_eq!(parsed.reference_images.len(), 1);
        assert_eq!(parsed.reference_images[0].media_type, "image/png");
        assert_eq!(
            parsed.reference_images[0].data_base64,
            STANDARD.encode(b"PNGDATA")
        );
    }

    #[test]
    fn decodes_json_data_url_images() {
        let images = decode_json_images(&[ImageRefBody {
            image_url: Some("data:image/webp;base64,UklGRg==".into()),
            b64_json: None,
            media_type: None,
        }])
        .unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].media_type, "image/webp");
        assert_eq!(images[0].data_base64, "UklGRg==");
    }
}
