//! Public, unauthenticated Roblox endpoints:
//!   GET https://apis.roblox.com/universes/v1/places/{placeId}/universe   -> {"universeId": N}
//!   GET https://games.roblox.com/v1/games?universeIds=a,b                -> {"data":[{"id","rootPlaceId","name"}]}
//!   GET https://thumbnails.roblox.com/v1/games/icons?universeIds=...      (square 512x512)
//!   GET https://thumbnails.roblox.com/v1/games/multiget/thumbnails?...    (16:9 768x432)
//! (multiget-place-details needs a logged-in cookie, so it isn't used.)

use anyhow::{anyhow, Context, Result};
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize)]
struct UniverseResp {
    #[serde(rename = "universeId")]
    universe_id: Option<u64>,
}

#[derive(Deserialize)]
struct GamesResp {
    data: Vec<GameInfo>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct GameInfo {
    pub id: u64,
    #[serde(rename = "rootPlaceId")]
    pub root_place_id: Option<u64>,
    pub name: String,
    /// Legacy genre ("All" means none), and the newer two-level genre.
    #[serde(default)]
    pub genre: Option<String>,
    #[serde(default)]
    pub genre_l1: Option<String>,
    /// The experience's description (plain text, written by its creator).
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub creator: Option<Creator>,
    /// ISO time the experience was created.
    #[serde(default)]
    pub created: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Creator {
    #[serde(default)]
    pub name: Option<String>,
}

impl GameInfo {
    /// Genre tags worth keeping ("All" / empty are not genres).
    pub fn genres(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for g in [&self.genre, &self.genre_l1].into_iter().flatten() {
            let g = g.trim();
            if g.is_empty() || g.eq_ignore_ascii_case("all") || v.iter().any(|x| x.eq_ignore_ascii_case(g)) {
                continue;
            }
            v.push(g.to_string());
        }
        v
    }
}

pub fn parse_games(text: &str) -> Result<Vec<GameInfo>> {
    Ok(serde_json::from_str::<GamesResp>(text)?.data)
}

#[derive(Deserialize)]
struct ThumbList {
    data: Vec<Thumb>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Thumb {
    #[serde(rename = "targetId")]
    pub target_id: u64,
    pub state: String,
    #[serde(rename = "imageUrl")]
    pub image_url: Option<String>,
}

#[derive(Deserialize)]
struct MultiThumbResp {
    data: Vec<MultiThumb>,
}

#[derive(Deserialize)]
struct MultiThumb {
    #[serde(rename = "universeId")]
    universe_id: u64,
    #[serde(default)]
    thumbnails: Vec<Thumb>,
}

pub fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!("pb-track/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(20))
        .build()?)
}

pub async fn universe_of(client: &reqwest::Client, place_id: u64) -> Result<u64> {
    let url = format!("https://apis.roblox.com/universes/v1/places/{place_id}/universe");
    let r: UniverseResp = client.get(url).send().await?.error_for_status()?.json().await?;
    r.universe_id.ok_or_else(|| anyhow!("place {place_id} has no universe (unavailable?)"))
}

fn join_ids(ids: &[u64]) -> String {
    ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",")
}

pub async fn games_info(client: &reqwest::Client, universes: &[u64]) -> Result<Vec<GameInfo>> {
    let url = format!("https://games.roblox.com/v1/games?universeIds={}", join_ids(universes));
    parse_games(&client.get(url).send().await?.error_for_status()?.text().await?)
}

/// Returns (universe_id, name, root_place_id).
pub async fn resolve(client: &reqwest::Client, place_id: u64, universe: Option<u64>) -> Result<(u64, String, Option<u64>)> {
    let u = match universe {
        Some(u) => u,
        None => universe_of(client, place_id).await?,
    };
    let info = games_info(client, &[u]).await?.into_iter().next().context("empty games response")?;
    Ok((u, info.name, info.root_place_id))
}

/// Square icons, keyed by universe id. Only "Completed" images are returned.
pub async fn icons(client: &reqwest::Client, universes: &[u64]) -> Result<HashMap<u64, String>> {
    let url = format!(
        "https://thumbnails.roblox.com/v1/games/icons?universeIds={}&returnPolicy=PlaceHolder&size=512x512&format=Png&isCircular=false",
        join_ids(universes)
    );
    let r: ThumbList = client.get(url).send().await?.error_for_status()?.json().await?;
    Ok(r.data
        .into_iter()
        .filter(|t| t.state == "Completed")
        .filter_map(|t| t.image_url.map(|u| (t.target_id, u)))
        .collect())
}

/// 16:9 banners, keyed by universe id.
pub async fn banners(client: &reqwest::Client, universes: &[u64]) -> Result<HashMap<u64, String>> {
    let url = format!(
        "https://thumbnails.roblox.com/v1/games/multiget/thumbnails?universeIds={}&countPerUniverse=1&defaults=true&size=768x432&format=Png&isCircular=false",
        join_ids(universes)
    );
    let r: MultiThumbResp = client.get(url).send().await?.error_for_status()?.json().await?;
    Ok(r.data
        .into_iter()
        .filter_map(|m| {
            let t = m.thumbnails.into_iter().find(|t| t.state == "Completed")?;
            Some((m.universe_id, t.image_url?))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_shapes() {
        let u: UniverseResp = serde_json::from_str(r#"{"universeId":994732206}"#).unwrap();
        assert_eq!(u.universe_id, Some(994732206));
        let g: GamesResp = serde_json::from_str(
            r#"{"data":[{"id":994732206,"rootPlaceId":2753915549,"name":"Blox Fruits","playing":1}]}"#,
        )
        .unwrap();
        assert_eq!(g.data[0].name, "Blox Fruits");
        assert_eq!(g.data[0].root_place_id, Some(2753915549));
        assert!(g.data[0].genres().is_empty());
        let g = parse_games(r#"{"data":[{"id":1,"rootPlaceId":2,"name":"X","genre":"All","genre_l1":"RPG"},{"id":3,"name":"Y","genre":"Town and City"}]}"#).unwrap();
        assert_eq!(g[0].genres(), vec!["RPG"]);
        assert_eq!(g[1].genres(), vec!["Town and City"]);
        let t: ThumbList = serde_json::from_str(
            r#"{"data":[{"targetId":1,"state":"Completed","imageUrl":"https://tr.rbxcdn.com/a/512/512/Image/Png","version":"x"}]}"#,
        )
        .unwrap();
        assert_eq!(t.data[0].image_url.as_deref(), Some("https://tr.rbxcdn.com/a/512/512/Image/Png"));
        let m: MultiThumbResp = serde_json::from_str(
            r#"{"data":[{"universeId":7,"error":null,"thumbnails":[{"targetId":99,"state":"Completed","imageUrl":"https://x/y.png","version":"1"}]}]}"#,
        )
        .unwrap();
        assert_eq!(m.data[0].universe_id, 7);
    }
}
