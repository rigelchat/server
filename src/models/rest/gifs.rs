use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct GifSearchQuery {
    pub q: String,
    #[serde(default)]
    pub locale: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct GifLocaleQuery {
    #[serde(default)]
    pub locale: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct GifRegisterShareRequest {
    pub id: String,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub locale: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GifMediaFormat {
    pub src: String,
    pub proxy_src: String,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GifResponse {
    pub id: String,
    pub slug: String,
    pub provider: String,
    pub title: String,
    pub url: String,
    pub src: String,
    pub proxy_src: String,
    pub width: i32,
    pub height: i32,
    pub media: BTreeMap<String, GifMediaFormat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GifCategoryTagResponse {
    pub name: String,
    pub src: String,
    pub proxy_src: String,
    pub gif: Option<GifResponse>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GifFeaturedResponse {
    pub gifs: Vec<GifResponse>,
    pub categories: Vec<GifCategoryTagResponse>,
}

#[derive(Debug, Deserialize)]
pub struct ResolveGifUrlsRequest {
    pub urls: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedGifEntry {
    pub url: String,
    pub proxy_url: String,
    pub width: i32,
    pub height: i32,
    #[serde(default)]
    pub media: BTreeMap<String, GifMediaFormat>,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub placeholder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveGifUrlsResponse {
    pub entries: Vec<ResolvedGifEntry>,
}
