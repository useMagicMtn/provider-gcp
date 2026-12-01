//! Discover publisher chat models through the configured Google region and ADC.
use crate::{GoogleProvider, Runtime};
use anyhow::Result;
use magicmtn_sdk::plugin::{DiscoveredModel, InferenceModel};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

impl GoogleProvider {
    pub(crate) async fn discover_models(&self) -> Result<Vec<DiscoveredModel>> {
        let runtime = self
            .runtime
            .get_or_try_init(|| async { Runtime::from_env() })
            .await?;
        let mut models = BTreeMap::new();
        let mut token: Option<String> = None;
        let mut seen = BTreeSet::new();
        loop {
            let mut url = runtime.endpoint.clone();
            url.set_path("/v1beta1/publishers/google/models");
            url.query_pairs_mut().append_pair("pageSize", "100");
            if let Some(token) = &token {
                url.query_pairs_mut().append_pair("pageToken", token);
            }
            let page = runtime.request(reqwest::Method::GET, url, None).await?;
            let entries = page["publisherModels"]
                .as_array()
                .filter(|items| items.len() <= 4096)
                .ok_or_else(|| invalid_catalog("catalog_invalid"))?;
            for entry in entries {
                let name = entry["name"]
                    .as_str()
                    .ok_or_else(|| invalid_catalog("catalog_identity_invalid"))?;
                let Some(model) = name.strip_prefix("publishers/google/models/") else {
                    continue;
                };
                // The current OpenAI translation serves Gemini text chat. Model
                // Garden also lists embeddings, live/audio and image generators.
                if !model.starts_with("gemini-")
                    || ["embedding", "image", "tts", "audio", "live", "robotics"]
                        .iter()
                        .any(|kind| model.contains(kind))
                {
                    continue;
                }
                if model.len() > 256
                    || !model
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.@".contains(&b))
                {
                    return Err(invalid_catalog("catalog_identity_invalid"));
                }
                if entry["launchStage"] == "DEPRECATED" {
                    continue;
                }
                let context = limit(&entry["inputTokenLimit"], 4096)?;
                let output = limit(&entry["outputTokenLimit"], 1024)?.min(context);
                let id = format!("google/{model}");
                let discovered = DiscoveredModel {
                    model: InferenceModel {
                        id: id.clone(),
                        name: entry["displayName"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or(model)
                            .into(),
                        context_window: context,
                        max_tokens: output,
                    },
                    deployment_required: false,
                };
                if models.len() >= 4096 || models.insert(id, discovered).is_some() {
                    return Err(invalid_catalog("catalog_duplicate_or_oversized"));
                }
            }
            match page.get("nextPageToken") {
                None | Some(Value::Null) => break,
                Some(Value::String(next)) if next.is_empty() => break,
                Some(Value::String(next))
                    if next.len() <= 4096 && seen.len() < 32 && seen.insert(next.clone()) =>
                {
                    token = Some(next.clone());
                }
                _ => return Err(invalid_catalog("catalog_pagination_invalid")),
            }
        }
        Ok(models.into_values().collect())
    }
}

fn limit(value: &Value, fallback: u32) -> Result<u32> {
    if value.is_null() {
        return Ok(fallback);
    }
    value
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| invalid_catalog("catalog_limits_invalid"))
}

pub(crate) fn invalid_catalog(reason: &str) -> anyhow::Error {
    crate::failure(
        magicmtn_sdk::plugin::ErrorCode::UpstreamUnavailable,
        reason,
        "Google returned an invalid or incomplete model catalog",
        "Verify Google publisher catalog access and refresh the provider model list.",
    )
}
