//! Native client for the DAAP/iCloud protocol of the Apple library.
//!
//! The REST web API and the desktop client don't share the same model of pins: the
//! official clients read `/databases/1/pins` and write DMAP edits to
//! `/databases/1/edit`. This module reuses the Store session, ADI and SAP of `upload`,
//! with nothing specific to Windows.

use crate::anisette::{self, Family};
use crate::error::CloudSyncError;
use crate::sgcourier::AGENT_USER_AGENT;
use crate::track_tags::TrackTags;
use crate::upload::{self, CloudConnection};
use std::path::Path;
use url::form_urlencoded;

/// DAAP base address of the official client.
pub const DEFAULT_DAAP_BASE: &str =
    "https://librarydaap.itunes.apple.com/WebObjects/MZDaap.woa/daap";

/// Metadata that the client asks for in the list of playlists.
pub const CONTAINERS_META: &str = "dmap.itemid,dmap.itemname,dmap.persistentid,dmap.parentcontainerid,com.apple.itunes.is-podcast-playlist,com.apple.itunes.special-playlist,com.apple.itunes.playlist-kind,com.apple.itunes.playlist-data,com.apple.itunes.genius-seed-track-id-listing,daap.playlistsongs";

/// A DMAP element: 4-byte tag, payload and children, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmapNode {
    pub tag: String,
    pub payload: Vec<u8>,
    pub children: Vec<DmapNode>,
}

impl DmapNode {
    /// First child with this tag.
    pub fn child(&self, tag: &str) -> Option<&DmapNode> {
        self.children.iter().find(|node| node.tag == tag)
    }

    /// All the descendants with this tag, in order of appearance.
    pub fn descendants<'a>(&'a self, tag: &str, out: &mut Vec<&'a DmapNode>) {
        for child in &self.children {
            if child.tag == tag {
                out.push(child);
            }
            child.descendants(tag, out);
        }
    }

    /// Big-endian 32-bit integer.
    pub fn u32(&self) -> Option<u32> {
        let bytes: [u8; 4] = self.payload.as_slice().try_into().ok()?;
        Some(u32::from_be_bytes(bytes))
    }

    /// Big-endian 16-bit integer.
    pub fn u16(&self) -> Option<u16> {
        let bytes: [u8; 2] = self.payload.as_slice().try_into().ok()?;
        Some(u16::from_be_bytes(bytes))
    }

    /// Big-endian 64-bit integer.
    pub fn u64(&self) -> Option<u64> {
        let bytes: [u8; 8] = self.payload.as_slice().try_into().ok()?;
        Some(u64::from_be_bytes(bytes))
    }

    /// DMAP text, without the null bytes at the end.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.payload)
            .trim_end_matches('\0')
            .to_string()
    }

    /// First descendant with this tag, the node itself included.
    pub fn find<'a>(&'a self, tag: &str) -> Option<&'a DmapNode> {
        if self.tag == tag {
            return Some(self);
        }
        self.children.iter().find_map(|child| child.find(tag))
    }
}

fn dmap_error(message: impl Into<String>) -> CloudSyncError {
    CloudSyncError::Bag(format!("invalid DMAP: {}", message.into()))
}

fn printable_tag(tag: &[u8]) -> bool {
    tag.len() == 4 && tag.iter().all(|byte| (32..=126).contains(byte))
}

/// The tags the client uses as containers; for the others, recursive parsing is tried
/// only if it takes exactly the whole payload.
fn known_container(tag: &str) -> bool {
    matches!(
        tag,
        "msrv"
            | "mupd"
            | "agar"
            | "agal"
            | "adbs"
            | "aply"
            | "apso"
            | "ajnr"
            | "ajne"
            | "mebs"
            | "meba"
            | "aeGS"
            | "ajns"
            | "mebr"
            | "mebp"
            | "mbcl"
            | "mida"
            | "mlcl"
            | "mlit"
            | "ajna"
            | "ajnm"
            | "ajnd"
            | "ajpn"
            | "aeBA"
            | "ajLi"
            | "aeBR"
            | "ajLr"
            | "mdcl"
    )
}

/// Parses a whole sequence of DMAP elements.
pub fn parse_dmap(data: &[u8]) -> Result<Vec<DmapNode>, CloudSyncError> {
    let mut nodes = Vec::new();
    let mut offset = 0usize;
    while offset < data.len() {
        if data.len() - offset < 8 {
            return Err(dmap_error("truncated header"));
        }
        let tag_bytes = &data[offset..offset + 4];
        if !printable_tag(tag_bytes) {
            return Err(dmap_error(format!("non-ASCII tag at offset {offset}")));
        }
        let tag = String::from_utf8(tag_bytes.to_vec()).map_err(|_| dmap_error("tag"))?;
        let length = u32::from_be_bytes(
            data[offset + 4..offset + 8]
                .try_into()
                .map_err(|_| dmap_error("length"))?,
        ) as usize;
        let payload_start = offset + 8;
        let end = payload_start
            .checked_add(length)
            .ok_or_else(|| dmap_error("length overflow"))?;
        if end > data.len() {
            return Err(dmap_error(format!(
                "{tag} declares {length} bytes past the end of the buffer"
            )));
        }
        let payload = data[payload_start..end].to_vec();
        let children = if known_container(&tag) {
            parse_dmap(&payload)?
        } else {
            // Some new containers aren't in the list yet: accept recursive parsing only
            // if it consumes the whole payload.
            parse_dmap(&payload).unwrap_or_default()
        };
        nodes.push(DmapNode {
            tag,
            payload,
            children,
        });
        offset = end;
    }
    if nodes.is_empty() && !data.is_empty() {
        return Err(dmap_error("no element"));
    }
    Ok(nodes)
}

/// Encodes an `application/x-www-form-urlencoded` body, keeping the order.
pub fn encode_form(fields: &[(&str, String)]) -> Vec<u8> {
    let mut serializer = form_urlencoded::Serializer::new(String::new());
    for (name, value) in fields {
        serializer.append_pair(name, value);
    }
    serializer.finish().into_bytes()
}

/// DAAP connection with the same identity used for cloud uploads.
pub struct DaapClient {
    connection: CloudConnection,
    base: String,
    cuid: String,
}

impl DaapClient {
    /// Opens the session and gets the CUID with the existing `cloud-info` flow.
    pub async fn connect(data_dir: &Path) -> Result<Self, CloudSyncError> {
        let (connection, info) = upload::connect_enabled(data_dir).await?;
        let base = std::env::var("AM_DAAP_BASE")
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_DAAP_BASE.to_string());
        Ok(Self {
            connection,
            base: base.trim_end_matches('/').to_string(),
            cuid: info.cuid,
        })
    }

    fn headers(
        &self,
        body: &[u8],
        content_type: &str,
    ) -> Result<Vec<(String, String)>, CloudSyncError> {
        let now = upload::now_seconds();
        let mut headers = anisette::uc_headers_family(&self.connection.identity, now, Family::Md)?;
        // DAAP uses the X-Apple-I-* family of the Windows device; no need to repeat the
        // MD/AMD families meant for other services.
        headers.retain(|(name, _)| {
            let lower = name.to_ascii_lowercase();
            !lower.starts_with("x-apple-md") && !lower.starts_with("x-apple-amd")
        });
        for (name, value) in headers.iter_mut() {
            match name.to_ascii_lowercase().as_str() {
                "user-agent" => *value = AGENT_USER_AGENT.to_string(),
                "accept-language" => *value = "en-us".to_string(),
                "x-apple-cuid" => *value = self.cuid.clone(),
                _ => {}
            }
        }
        headers.extend([
            ("X-Apple-Itre".to_string(), "0".to_string()),
            (
                "Client-ITunes-Sharing-Version".to_string(),
                "3.15".to_string(),
            ),
            ("Client-DAAP-Version".to_string(), "3.13".to_string()),
            (
                "Client-Cloud-DAAP-Version".to_string(),
                "1.6/AMPLibraryAgent-1.7.3.57".to_string(),
            ),
            ("X-Apple-Private-Listening".to_string(), "false".to_string()),
            ("X-DAAP-Supported-Features".to_string(), "1867".to_string()),
            ("Cache-Control".to_string(), "no-cache".to_string()),
            ("Content-Type".to_string(), content_type.to_string()),
        ]);
        if let Some(sap) = &self.connection.sap {
            match sap.action_signature(body) {
                Ok(signature) => headers.push(("X-Apple-ActionSignature".to_string(), signature)),
                Err(error) => {
                    tracing::warn!("DAAP signature failed ({error}); sending unsigned")
                }
            }
        }
        Ok(headers)
    }

    async fn post(
        &self,
        path: &str,
        body: Vec<u8>,
        content_type: &str,
    ) -> Result<Vec<u8>, CloudSyncError> {
        let url = format!("{}{}", self.base, path);
        let headers = self.headers(&body, content_type)?;
        let mut request = self.connection.http.post(url).body(body);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let response = request
            .send()
            .await
            .map_err(|error| CloudSyncError::transport(&error))?;
        let status = response.status();
        let bytes = response
            .bytes()
            .await
            .map_err(|error| CloudSyncError::transport(&error))?;
        if !status.is_success() {
            return Err(CloudSyncError::Unexpected {
                status: status.as_u16(),
                body: String::from_utf8_lossy(&bytes).chars().take(300).collect(),
            });
        }
        Ok(bytes.to_vec())
    }

    async fn post_form(
        &self,
        path: &str,
        fields: &[(&str, String)],
    ) -> Result<Vec<u8>, CloudSyncError> {
        self.post(
            path,
            encode_form(fields),
            "application/x-www-form-urlencoded",
        )
        .await
    }
}

/// A playlist read from DAAP, with both identifiers that pins need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistRef {
    /// ID REST/library (`ulid`, such as `p.vMO5...`).
    pub id: String,
    pub name: String,
    /// Numeric cloud ID (`miid`), used in DMAP edits.
    pub cloud_id: u32,
    /// Persistent ID a 64 bit (`mper`).
    pub persistent_id: u64,
    /// ID of the catalogue playlist, if there is one (`ajPG`).
    pub catalog_id: Option<String>,
    /// `aePK`: 1 for an ordinary playlist, 3 for a Genius station.
    pub kind: u8,
    /// Genius seeds found in the library (`aeGS/miid`).
    pub genius_seed_cloud_ids: Vec<u32>,
}

/// A song of the DAAP library, with the mapping that Genius seeds need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaapTrackRef {
    /// ID REST/library (`ulid`, such as `i.b1JEoQEioxvNL3Q`).
    pub id: String,
    pub name: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: Option<u64>,
    pub disc_number: Option<u32>,
    pub track_number: Option<u32>,
    /// Numeric cloud ID (`miid`), used in `aeGS/miid`.
    pub cloud_id: u32,
}

/// A pin read from `/databases/1/pins`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinRef {
    pub position_uuid: String,
    pub item_kind: u8,
    pub cloud_id: u32,
    pub pin_action: i32,
}

/// Consistent snapshot of the DAAP library, used to build an edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaapSnapshot {
    pub revision: u32,
    pub playlists: Vec<PlaylistRef>,
    pub pins: Vec<PinRef>,
}

impl DaapSnapshot {
    pub fn playlist(&self, id: &str) -> Option<&PlaylistRef> {
        self.playlists.iter().find(|playlist| playlist.id == id)
    }

    pub fn pin_for(&self, playlist: &PlaylistRef) -> Option<&PinRef> {
        self.pins
            .iter()
            .find(|pin| pin.cloud_id == playlist.cloud_id)
    }

    /// A Genius station, not an ordinary playlist with the same name.
    pub fn station(&self, id: &str) -> Option<&PlaylistRef> {
        self.playlist(id).filter(|playlist| playlist.kind == 3)
    }

    pub fn stations(&self) -> impl Iterator<Item = &PlaylistRef> {
        self.playlists.iter().filter(|playlist| playlist.kind == 3)
    }
}

/// Where a pin moves: to the top or after another pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinMoveTarget {
    Top,
    After(String),
}

/// A pin operation to serialize in a single DAAP edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinEdit {
    Append {
        playlist: PlaylistRef,
        position_uuid: String,
        pin_action: i32,
    },
    Delete {
        playlist: PlaylistRef,
    },
    Move {
        playlist: PlaylistRef,
        position_uuid: String,
        after: PinMoveTarget,
    },
    SetAction {
        playlist: PlaylistRef,
        position_uuid: String,
        pin_action: i32,
    },
}

impl PinEdit {
    /// Append with the `drillIn` action seen in the official pins (3).
    pub fn append(playlist: PlaylistRef, position_uuid: impl Into<String>) -> Self {
        Self::Append {
            playlist,
            position_uuid: position_uuid.into(),
            pin_action: 3,
        }
    }

    pub fn delete(playlist: PlaylistRef) -> Self {
        Self::Delete { playlist }
    }

    /// Builds a move with the location UUID given by the caller.
    ///
    /// The official client makes a new UUID for every move: it doesn't reuse the one of
    /// the pin read from the snapshot.
    pub fn move_to_top(playlist: PlaylistRef, position_uuid: impl Into<String>) -> Self {
        Self::Move {
            playlist,
            position_uuid: position_uuid.into(),
            after: PinMoveTarget::Top,
        }
    }

    pub fn move_after(
        playlist: PlaylistRef,
        position_uuid: impl Into<String>,
        after: impl Into<String>,
    ) -> Self {
        Self::Move {
            playlist,
            position_uuid: position_uuid.into(),
            after: PinMoveTarget::After(after.into()),
        }
    }

    /// Moves to the top with a new location UUID, like the official client.
    pub fn move_to_top_fresh(playlist: PlaylistRef) -> Self {
        Self::move_to_top(playlist, uuid::Uuid::new_v4().to_string())
    }

    /// Moves after another pin with a new location UUID.
    pub fn move_after_fresh(playlist: PlaylistRef, after: impl Into<String>) -> Self {
        Self::move_after(playlist, uuid::Uuid::new_v4().to_string(), after)
    }
}

fn one_root(nodes: Vec<DmapNode>, expected: &str) -> Result<DmapNode, CloudSyncError> {
    if nodes.len() != 1 || nodes[0].tag != expected {
        return Err(dmap_error(format!(
            "expected answer {expected}, received {} roots",
            nodes.len()
        )));
    }
    Ok(nodes.into_iter().next().expect("one root"))
}

fn list_items(root: &DmapNode) -> Result<Vec<&DmapNode>, CloudSyncError> {
    // An empty list (no pins, for example) comes without `mlcl`.
    let Some(list) = root.child("mlcl") else {
        return Ok(Vec::new());
    };
    Ok(list
        .children
        .iter()
        .filter(|node| node.tag == "mlit")
        .collect())
}

fn required_u32(node: &DmapNode, tag: &str) -> Result<u32, CloudSyncError> {
    node.child(tag)
        .and_then(DmapNode::u32)
        .ok_or_else(|| dmap_error(format!("field {tag} missing or not uint32")))
}

fn required_text(node: &DmapNode, tag: &str) -> Result<String, CloudSyncError> {
    node.child(tag)
        .map(DmapNode::text)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| dmap_error(format!("field {tag} missing or empty")))
}

fn parse_playlists(root: &DmapNode) -> Result<Vec<PlaylistRef>, CloudSyncError> {
    let mut playlists = Vec::new();
    for item in list_items(root)? {
        let id = required_text(item, "ulid")?;
        let name = required_text(item, "minm")?;
        let cloud_id = required_u32(item, "miid")?;
        let persistent_id = item
            .child("mper")
            .and_then(DmapNode::u64)
            .unwrap_or(cloud_id as u64);
        let catalog_id = item.child("ajPG").map(DmapNode::text);
        let kind = item
            .child("aePK")
            .and_then(|node| {
                if node.payload.len() == 1 {
                    Some(node.payload[0])
                } else {
                    node.u32().map(|value| value as u8)
                }
            })
            .unwrap_or(0);
        let genius_seed_cloud_ids = item
            .child("aeGS")
            .map(|node| {
                let children = if node.children.is_empty() && !node.payload.is_empty() {
                    parse_dmap(&node.payload).unwrap_or_default()
                } else {
                    node.children.clone()
                };
                children
                    .iter()
                    .filter(|child| child.tag == "miid")
                    .filter_map(DmapNode::u32)
                    .collect()
            })
            .unwrap_or_default();
        playlists.push(PlaylistRef {
            id,
            name,
            cloud_id,
            persistent_id,
            catalog_id,
            kind,
            genius_seed_cloud_ids,
        });
    }
    Ok(playlists)
}

fn parse_library_tracks(root: &DmapNode) -> Result<Vec<DaapTrackRef>, CloudSyncError> {
    let mut tracks = Vec::new();
    for item in list_items(root)? {
        if item
            .child("mikd")
            .and_then(|node| node.payload.first().copied())
            != Some(2)
        {
            continue;
        }
        let Some(id) = item
            .child("ulid")
            .map(DmapNode::text)
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        let Ok(cloud_id) = required_u32(item, "miid") else {
            continue;
        };
        tracks.push(DaapTrackRef {
            id,
            name: item.child("minm").map(DmapNode::text).unwrap_or_default(),
            artist: item.child("asar").map(DmapNode::text).unwrap_or_default(),
            album: item.child("asal").map(DmapNode::text).unwrap_or_default(),
            duration_ms: item.child("astm").and_then(DmapNode::u32).map(u64::from),
            disc_number: item.child("asdn").and_then(DmapNode::u16).map(u32::from),
            track_number: item.child("astn").and_then(DmapNode::u16).map(u32::from),
            cloud_id,
        });
    }
    Ok(tracks)
}

fn parse_station_item_cloud_ids(root: &DmapNode) -> Result<Vec<u32>, CloudSyncError> {
    Ok(list_items(root)?
        .into_iter()
        .filter_map(|item| item.child("miid").and_then(DmapNode::u32))
        .collect())
}

fn parse_pins(root: &DmapNode) -> Result<Vec<PinRef>, CloudSyncError> {
    let mut pins = Vec::new();
    for item in list_items(root)? {
        pins.push(PinRef {
            position_uuid: required_text(item, "ajlp")?,
            item_kind: item
                .child("mikd")
                .map(|node| node.payload.first().copied().unwrap_or(0))
                .unwrap_or(0),
            cloud_id: required_u32(item, "miid")?,
            pin_action: item.child("ajtp").and_then(DmapNode::u32).unwrap_or(0) as i32,
        });
    }
    Ok(pins)
}

impl DaapClient {
    /// Reads revision, playlists and pins with read-only DAAP requests.
    pub async fn snapshot(&self) -> Result<DaapSnapshot, CloudSyncError> {
        let update = self
            .post_form("/update", &[("session-id", "0".to_string())])
            .await?;
        let update_root = one_root(parse_dmap(&update)?, "mupd")?;
        let revision = required_u32(&update_root, "musr")?;

        let containers = self
            .post_form(
                "/databases/1/containers",
                &[
                    ("session-id", "0".to_string()),
                    ("revision-number", "1".to_string()),
                    ("delta", "0".to_string()),
                    ("meta", CONTAINERS_META.to_string()),
                ],
            )
            .await?;
        let containers_root = one_root(parse_dmap(&containers)?, "aply")?;
        let playlists = parse_playlists(&containers_root)?;

        let pins = self
            .post_form(
                "/databases/1/pins",
                &[
                    ("session-id", "0".to_string()),
                    ("revision-number", "1".to_string()),
                    ("type", "music".to_string()),
                    ("meta", "all".to_string()),
                ],
            )
            .await?;
        let pins_root = one_root(parse_dmap(&pins)?, "ajnr")?;
        let pins = parse_pins(&pins_root)?;
        Ok(DaapSnapshot {
            revision,
            playlists,
            pins,
        })
    }

    /// Reads the songs of the DAAP library with the `ulid`/`miid` mapping.
    ///
    /// This only reads: Genius seeds use the numeric `miid`, not the ID (`i.*`) that
    /// MusicKit shows.
    pub async fn library_tracks(&self) -> Result<Vec<DaapTrackRef>, CloudSyncError> {
        let root = one_root(self.library_items_raw().await?, "adbs")?;
        parse_library_tracks(&root)
    }

    /// The editable tags of a library song, looked up by its library ID (`i.*`) or its
    /// catalogue one. `None` if it isn't there. Read only.
    pub async fn track_tags(&self, id: &str) -> Result<Option<TrackTags>, CloudSyncError> {
        let catalog: Option<u64> = id.parse().ok();
        self.find_track_tags(|item| match catalog {
            Some(number) => ["ajra", "ajsa", "ajaa"]
                .iter()
                .any(|tag| item.child(tag).and_then(DmapNode::u64) == Some(number)),
            None => item.child("ulid").is_some_and(|node| node.text() == id),
        })
        .await
    }

    /// Like [`Self::track_tags`], with the numeric cloud ID (`miid`).
    pub async fn track_tags_by_cloud_id(
        &self,
        cloud_id: u32,
    ) -> Result<Option<TrackTags>, CloudSyncError> {
        self.find_track_tags(|item| item.child("miid").and_then(DmapNode::u32) == Some(cloud_id))
            .await
    }

    async fn find_track_tags(
        &self,
        wanted: impl Fn(&DmapNode) -> bool,
    ) -> Result<Option<TrackTags>, CloudSyncError> {
        let root = one_root(self.library_items_raw().await?, "adbs")?;
        Ok(list_items(&root)?
            .into_iter()
            .find(|item| wanted(item))
            .and_then(TrackTags::from_item))
    }

    /// The tags of every song, each with the IDs that lists call it by: the library one
    /// (`i.*`) and the catalogue ones. Read only.
    pub async fn library_tags(&self) -> Result<Vec<(Vec<String>, TrackTags)>, CloudSyncError> {
        let root = one_root(self.library_items_raw().await?, "adbs")?;
        let named = |item: &DmapNode| {
            let mut ids: Vec<String> = item.child("ulid").map(DmapNode::text).into_iter().collect();
            for tag in ["ajra", "ajsa", "ajaa"] {
                let id = item.child(tag).and_then(DmapNode::u64);
                ids.extend(id.filter(|id| *id != 0).map(|id| id.to_string()));
            }
            ids.retain(|id| !id.is_empty());
            ids.sort();
            ids.dedup();
            Some((ids, TrackTags::from_item(item)?))
        };
        Ok(list_items(&root)?.into_iter().filter_map(named).collect())
    }

    /// Every song of the library with every tag the server knows, as raw DMAP nodes.
    /// Read only.
    pub async fn library_items_raw(&self) -> Result<Vec<DmapNode>, CloudSyncError> {
        let bytes = self
            .post_form(
                "/databases/1/items",
                &[
                    ("session-id", "0".to_string()),
                    ("revision-number", "1".to_string()),
                    ("delta", "0".to_string()),
                    ("type", "music".to_string()),
                    ("meta", "all".to_string()),
                ],
            )
            .await?;
        parse_dmap(&bytes)
    }

    /// Cloud IDs of all the songs of a DAAP playlist or station.
    ///
    /// The server ignores offset and limit on this endpoint and returns the whole `apso`
    /// list: the caller pages it locally and keeps it cached.
    pub async fn station_item_cloud_ids(&self, cloud_id: u32) -> Result<Vec<u32>, CloudSyncError> {
        let path = format!("/databases/1/containers/{cloud_id}/items");
        let bytes = self
            .post_form(
                &path,
                &[
                    ("session-id", "0".to_string()),
                    ("revision-number", "1".to_string()),
                    ("delta", "0".to_string()),
                    ("type", "music".to_string()),
                    ("meta", "all".to_string()),
                ],
            )
            .await?;
        let nodes = parse_dmap(&bytes)?;
        let root = nodes
            .iter()
            .find(|node| matches!(node.tag.as_str(), "adbs" | "aply" | "apso"))
            .ok_or_else(|| {
                let tags = nodes
                    .iter()
                    .map(|node| node.tag.as_str())
                    .collect::<Vec<_>>()
                    .join(",");
                dmap_error(format!("unexpected DAAP items root: {tags}"))
            })?;
        parse_station_item_cloud_ids(root)
    }

    /// Current revision of the library, without downloading playlists or pins.
    pub async fn current_revision(&self) -> Result<u32, CloudSyncError> {
        let update = self
            .post_form("/update", &[("session-id", "0".to_string())])
            .await?;
        let root = one_root(parse_dmap(&update)?, "mupd")?;
        required_u32(&root, "musr")
    }

    /// DAAP long poll: `/update?revision-number=<since>` waits until another client
    /// changes the library. Returns the new revision, or `None` if `wait` runs out with
    /// no news (or the server answers with the same revision).
    pub async fn wait_for_revision(
        &self,
        since: u32,
        wait: std::time::Duration,
    ) -> Result<Option<u32>, CloudSyncError> {
        // The official client passes `revision-number` in the query string: in the form
        // body, the server answers at once with the current revision.
        let fields = [("session-id", "0".to_string())];
        let path = format!("/update?revision-number={since}");
        let request = self.post_form(&path, &fields);
        match tokio::time::timeout(wait, request).await {
            Err(_elapsed) => Ok(None),
            Ok(Err(error)) => Err(error),
            Ok(Ok(bytes)) => {
                let root = one_root(parse_dmap(&bytes)?, "mupd")?;
                let revision = required_u32(&root, "musr")?;
                Ok((revision != since).then_some(revision))
            }
        }
    }

    /// `delta` request: only the containers (playlists) changed between `since` and
    /// `current`. Returns the raw decoded DMAP answer.
    pub async fn containers_delta(
        &self,
        current: u32,
        since: u32,
    ) -> Result<Vec<DmapNode>, CloudSyncError> {
        let bytes = self
            .post_form(
                "/databases/1/containers",
                &[
                    ("session-id", "0".to_string()),
                    ("revision-number", current.to_string()),
                    ("delta", since.to_string()),
                    ("meta", CONTAINERS_META.to_string()),
                ],
            )
            .await?;
        parse_dmap(&bytes)
    }

    /// IDs of the playlists changed between `since` and `current` according to the DAAP
    /// delta. `None` when the answer reports deletions (`mudl`) or can't be read: the
    /// caller must fall back to a full sync.
    pub async fn changed_playlists(
        &self,
        current: u32,
        since: u32,
    ) -> Result<Option<Vec<String>>, CloudSyncError> {
        let nodes = self.containers_delta(current, since).await?;
        let root = one_root(nodes, "aply")?;
        if root
            .child("mudl")
            .is_some_and(|deleted| !deleted.children.is_empty())
        {
            return Ok(None);
        }
        if root.child("mlcl").is_none() {
            return Ok(Some(Vec::new()));
        }
        Ok(Some(
            parse_playlists(&root)?
                .into_iter()
                .map(|playlist| playlist.id)
                .collect(),
        ))
    }

    /// Asks for the cloud URLs, artwork or lyrics with the native DMAP body.
    ///
    /// It is a `POST` with `application/x-dmap-tagged`, like the official client. It
    /// doesn't upload assets.
    pub async fn cloud_asset_info(
        &self,
        database: u32,
        request_type: CloudAssetRequestType,
        assets: &[CloudAssetInfo],
    ) -> Result<CloudAssetInfoResponse, CloudSyncError> {
        let body = build_cloud_asset_info_body(request_type, assets, upload::now_seconds())?;
        let response = self
            .post(
                &request_type.path(database),
                body,
                "application/x-dmap-tagged",
            )
            .await?;
        parse_cloud_asset_info_response(request_type, &response)
    }

    /// Writes a `ChangeTracks` edit and returns the `mebp` answer.
    ///
    /// The call changes the account: use it only after offline validation and with
    /// authorization.
    pub async fn write_change_tracks_edit(
        &self,
        database: u32,
        edit: &ChangeTracksEdit,
    ) -> Result<DmapNode, CloudSyncError> {
        let mut edit = edit.clone();
        if edit.timestamp.is_none() {
            edit.timestamp = Some(upload::now_seconds() as u32);
        }
        let body = build_change_tracks_edit_body(&edit)?;
        let response = self
            .post(
                &format!("/databases/{database}/edit"),
                body,
                "application/x-dmap-tagged",
            )
            .await?;
        let root = one_root(parse_dmap(&response)?, "mebp")?;
        let status = root.find("mstt").and_then(DmapNode::u32).unwrap_or(0);
        if status != 200 {
            return Err(CloudSyncError::Unexpected {
                status: 200,
                body: format_dmap(&response),
            });
        }
        Ok(root)
    }

    /// Writes a Genius `AddPlaylists` edit and checks the `mebp` answer.
    ///
    /// The call changes the account: use it only after offline validation and with
    /// explicit authorization.
    pub async fn write_add_genius_playlist_edit(
        &self,
        database: u32,
        edit: &AddGeniusPlaylistEdit,
    ) -> Result<DmapNode, CloudSyncError> {
        let mut edit = edit.clone();
        if edit.timestamp.is_none() {
            edit.timestamp = Some(upload::now_seconds() as u32);
        }
        let body = build_add_genius_playlist_edit_body(&edit)?;
        let response = self
            .post(
                &format!("/databases/{database}/edit"),
                body,
                "application/x-dmap-tagged",
            )
            .await?;
        let root = one_root(parse_dmap(&response)?, "mebp")?;
        let status = root.find("mstt").and_then(DmapNode::u32).unwrap_or(0);
        if status != 200 {
            return Err(CloudSyncError::Unexpected {
                status: 200,
                body: format_dmap(&response),
            });
        }
        Ok(root)
    }

    /// Writes a `DeletePlaylists` edit and checks the `mebp` answer.
    ///
    /// Like the other edits, the call changes the account: use it only after offline
    /// validation and with authorization.
    pub async fn write_delete_playlists_edit(
        &self,
        database: u32,
        edit: &DeletePlaylistsEdit,
    ) -> Result<DmapNode, CloudSyncError> {
        let mut edit = edit.clone();
        if edit.timestamp.is_none() {
            edit.timestamp = Some(upload::now_seconds() as u32);
        }
        let body = build_delete_playlists_edit_body(&edit)?;
        let response = self
            .post(
                &format!("/databases/{database}/edit"),
                body,
                "application/x-dmap-tagged",
            )
            .await?;
        let root = one_root(parse_dmap(&response)?, "mebp")?;
        let status = root.find("mstt").and_then(DmapNode::u32).unwrap_or(0);
        if status != 200 {
            return Err(CloudSyncError::Unexpected {
                status: 200,
                body: format_dmap(&response),
            });
        }
        Ok(root)
    }

    /// Removes the custom lyrics or cover of a song. The lyrics go back to those of
    /// Apple Music, while the cover stays empty. Changes the account.
    pub async fn remove_track_asset(
        &self,
        cloud_id: u32,
        kind: TrackAssetKind,
    ) -> Result<(), CloudSyncError> {
        let revision = self.current_revision().await?;
        let body = build_remove_asset_body(cloud_id, kind, revision, upload::now_seconds() as u32);
        let response = self
            .post("/databases/1/edit", body, "application/x-dmap-tagged")
            .await?;
        let nodes = parse_dmap(&response)?;
        let status = nodes
            .iter()
            .find_map(|node| node.find("mstt"))
            .and_then(DmapNode::u32)
            .unwrap_or(0);
        if status != 200 {
            return Err(CloudSyncError::Unexpected {
                status: 200,
                body: format_dmap(&response),
            });
        }
        Ok(())
    }

    /// Writes a sequence of pin edits and reads the snapshot again.
    ///
    /// The call changes the account: use it only after offline validation.
    pub async fn write_pin_edits(&self, edits: &[PinEdit]) -> Result<DaapSnapshot, CloudSyncError> {
        let current = self.snapshot().await?;
        self.write_pin_edits_with_snapshot(&current, edits).await
    }

    /// Writes with a snapshot already read, avoiding a second handshake.
    pub async fn write_pin_edits_with_snapshot(
        &self,
        current: &DaapSnapshot,
        edits: &[PinEdit],
    ) -> Result<DaapSnapshot, CloudSyncError> {
        let body = build_pin_edit_body(edits, current.revision, upload::now_seconds() as u32)?;
        let response = self
            .post("/databases/1/edit", body, "application/x-dmap-tagged")
            .await?;
        let root = one_root(parse_dmap(&response)?, "ajns")?;
        let status = root.find("mstt").and_then(DmapNode::u32).unwrap_or(0);
        if status != 200 {
            return Err(CloudSyncError::Unexpected {
                status: 200,
                body: format_dmap(&response),
            });
        }
        self.snapshot().await
    }
}

/// Outcome of a step of [`DaapWatcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchOutcome {
    /// First read of the revision: no change to report.
    Baseline(u32),
    /// Another client changed the library. `playlists` holds the IDs (`ulid`) of the
    /// playlists changed according to the DAAP delta; `None` if the delta isn't
    /// available or has deletions: a full sync is needed.
    Changed {
        revision: u32,
        playlists: Option<Vec<String>>,
    },
    /// Nothing new within the wait.
    Quiet,
}

/// Listens for changes to the Apple library (long poll on DAAP `/update`) with a single
/// session, instead of downloading everything at fixed intervals. The value is handed
/// from one step to the next: no lock is needed.
#[derive(Default)]
pub struct DaapWatcher {
    client: Option<DaapClient>,
    revision: Option<u32>,
}

impl DaapWatcher {
    /// Longest wait of a single long-poll request.
    pub const WAIT: std::time::Duration = std::time::Duration::from_secs(25);
    /// If the server answers at once with no news (not a real long poll), wait at least
    /// this long before asking again.
    const MIN_CYCLE: std::time::Duration = std::time::Duration::from_secs(5);

    pub fn new() -> Self {
        Self::default()
    }

    /// One step: connects if needed, then waits for a new revision. On an error the
    /// session is dropped and it starts over.
    pub async fn step(mut self, data_dir: &Path) -> (Self, Result<WatchOutcome, CloudSyncError>) {
        let result = self.step_inner(data_dir).await;
        if result.is_err() {
            self.client = None;
            self.revision = None;
        }
        (self, result)
    }

    async fn step_inner(&mut self, data_dir: &Path) -> Result<WatchOutcome, CloudSyncError> {
        if self.client.is_none() {
            self.client = Some(DaapClient::connect(data_dir).await?);
            self.revision = None;
        }
        let client = self.client.as_ref().expect("client just created");
        let Some(known) = self.revision else {
            let revision = client.current_revision().await?;
            self.revision = Some(revision);
            return Ok(WatchOutcome::Baseline(revision));
        };
        let started = std::time::Instant::now();
        let outcome = client.wait_for_revision(known, Self::WAIT).await?;
        match outcome {
            Some(revision) => {
                self.revision = Some(revision);
                let playlists = match client.changed_playlists(revision, known).await {
                    Ok(list) => list,
                    Err(error) => {
                        tracing::warn!("DAAP delta unavailable ({error}); full sync");
                        None
                    }
                };
                Ok(WatchOutcome::Changed {
                    revision,
                    playlists,
                })
            }
            None => {
                let elapsed = started.elapsed();
                if elapsed < Self::MIN_CYCLE {
                    tokio::time::sleep(Self::MIN_CYCLE - elapsed).await;
                }
                Ok(WatchOutcome::Quiet)
            }
        }
    }
}

fn dmap_element(tag: &[u8; 4], payload: Vec<u8>) -> Vec<u8> {
    let mut out = tag.to_vec();
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&payload);
    out
}

fn dmap_container(tag: &[u8; 4], children: Vec<Vec<u8>>) -> Vec<u8> {
    dmap_element(tag, children.concat())
}

fn dmap_u32(tag: &[u8; 4], value: u32) -> Vec<u8> {
    dmap_element(tag, value.to_be_bytes().to_vec())
}

fn dmap_u16(tag: &[u8; 4], value: u16) -> Vec<u8> {
    dmap_element(tag, value.to_be_bytes().to_vec())
}

fn dmap_u64(tag: &[u8; 4], value: u64) -> Vec<u8> {
    dmap_element(tag, value.to_be_bytes().to_vec())
}

fn dmap_byte(tag: &[u8; 4], value: u8) -> Vec<u8> {
    dmap_element(tag, vec![value])
}

fn dmap_text(tag: &[u8; 4], value: &str) -> Vec<u8> {
    dmap_element(tag, value.as_bytes().to_vec())
}

/// Custom file of a song, with the `ajat` value that names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackAssetKind {
    Artwork = 1,
    Lyrics = 2,
}

/// Serializes the native edit `RemoveLyricAssets`/`RemoveArtworkAssets`.
fn build_remove_asset_body(
    cloud_id: u32,
    kind: TrackAssetKind,
    revision: u32,
    timestamp: u32,
) -> Vec<u8> {
    let item = dmap_container(b"mlit", vec![dmap_u32(b"miid", cloud_id)]);
    dmap_container(
        b"ajRA",
        vec![
            dmap_u32(b"mstc", timestamp),
            dmap_u32(b"mlid", 0),
            dmap_u32(b"musr", revision),
            dmap_byte(b"ajat", kind as u8),
            dmap_container(b"mlcl", vec![item]),
        ],
    )
}

fn normalized_uuid(value: &str) -> Result<String, CloudSyncError> {
    let uuid = uuid::Uuid::parse_str(value)
        .map_err(|error| dmap_error(format!("invalid UUID {value}: {error}")))?;
    Ok(uuid.to_string().to_uppercase())
}

/// Serializes an `ajne` edit as the official client does.
pub fn build_pin_edit_body(
    edits: &[PinEdit],
    revision: u32,
    timestamp: u32,
) -> Result<Vec<u8>, CloudSyncError> {
    if edits.is_empty() {
        return Err(dmap_error("no pin edit to serialize"));
    }
    let mut operations = Vec::new();
    for edit in edits {
        let (tag, playlist, position_uuid, pin_action, after) = match edit {
            PinEdit::Append {
                playlist,
                position_uuid,
                pin_action,
            } => (
                b"ajna",
                playlist,
                Some(position_uuid),
                Some(*pin_action),
                None,
            ),
            PinEdit::Delete { playlist } => (b"ajnd", playlist, None, None, None),
            PinEdit::Move {
                playlist,
                position_uuid,
                after,
            } => (b"ajnm", playlist, Some(position_uuid), None, Some(after)),
            PinEdit::SetAction {
                playlist,
                position_uuid,
                pin_action,
            } => (
                b"ajpn",
                playlist,
                Some(position_uuid),
                Some(*pin_action),
                None,
            ),
        };
        let mut fields = vec![dmap_u32(b"miid", playlist.cloud_id), dmap_byte(b"mikd", 1)];
        if let Some(position_uuid) = position_uuid {
            fields.push(dmap_text(b"ajlp", &normalized_uuid(position_uuid)?));
        }
        if let Some(pin_action) = pin_action {
            fields.push(dmap_u32(b"ajtp", pin_action as u32));
        }
        if let Some(after) = after {
            match after {
                PinMoveTarget::Top => fields.push(dmap_u32(b"ajpt", 1)),
                PinMoveTarget::After(uuid) => {
                    fields.push(dmap_text(b"ajli", &normalized_uuid(uuid)?));
                }
            }
        }
        operations.push(dmap_container(tag, fields));
    }
    let tracker = dmap_container(b"mbcl", operations);
    Ok(dmap_container(
        b"ajne",
        vec![
            dmap_u32(b"mstc", timestamp),
            dmap_u32(b"mlid", 0),
            dmap_u32(b"musr", revision),
            tracker,
        ],
    ))
}

/// What the native serializer writes for a zeroed block of smart options.
///
/// 112 bytes, with only byte 3 set to `1`. It is not a real station: the Genius meaning
/// is given separately by `aePK`, `aeGS` and the seeds.
pub fn native_zero_options_smart_info() -> [u8; 112] {
    let mut info = [0u8; 112];
    info[3] = 1;
    info
}

/// A new Genius station, serialized as an `AddPlaylists` edit (`meba`).
///
/// Seeds are numeric cloud IDs of the library (`miid`), not MusicKit catalogue IDs.
/// `smart_info` must be a 112-byte blob made by the native serializer; the builder
/// doesn't make up a meaning for its fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddGeniusPlaylistEdit {
    pub revision: u32,
    pub session_id: u32,
    pub timestamp: Option<u32>,
    pub aj_fa: Option<u8>,
    pub aj_fl: Option<u8>,
    pub name: String,
    pub seed_cloud_ids: Vec<u32>,
    pub smart_info: [u8; 112],
    pub is_default_smart_playlist: bool,
    /// Optional values of the native tags `aePs` and `aePr`.
    pub special_playlist: Option<u8>,
    pub special_playlist_flags: Option<u8>,
    /// Optional explicit items in `mida`; a new Genius station usually has none.
    pub item_cloud_ids: Vec<u32>,
}

impl AddGeniusPlaylistEdit {
    pub fn new(name: impl Into<String>, seed_cloud_ids: Vec<u32>, smart_info: [u8; 112]) -> Self {
        Self {
            revision: 0,
            session_id: 0,
            timestamp: None,
            aj_fa: None,
            aj_fl: None,
            name: name.into(),
            seed_cloud_ids,
            smart_info,
            is_default_smart_playlist: false,
            // Values of the zeroed playlist block read by the native writer.
            special_playlist: Some(8),
            special_playlist_flags: Some(0),
            item_cloud_ids: Vec::new(),
        }
    }
}

fn genius_playlist_data(edit: &AddGeniusPlaylistEdit) -> Result<Vec<u8>, CloudSyncError> {
    let mut dictionary = plist::Dictionary::new();
    dictionary.insert(
        "isDefaultSmartPlaylist".to_string(),
        plist::Value::Boolean(edit.is_default_smart_playlist),
    );
    dictionary.insert(
        "smartInfo".to_string(),
        plist::Value::Data(edit.smart_info.to_vec()),
    );
    dictionary.insert(
        "geniusSeedTrackIDs".to_string(),
        plist::Value::Array(
            edit.seed_cloud_ids
                .iter()
                .map(|id| plist::Value::Integer(plist::Integer::from(*id)))
                .collect(),
        ),
    );
    let mut data = Vec::new();
    plist::Value::Dictionary(dictionary)
        .to_writer_binary(&mut data)
        .map_err(|error| CloudSyncError::Plist(error.to_string()))?;
    Ok(data)
}

/// Serializes the `meba` DMAP body of a new Genius station.
///
/// The order follows `CollectNewPlaylistInfo`: `aePK`, `aePs`/`aePr`, `aePD`, `aeGS`
/// with the `miid` seeds, then `mida` for the explicit items (usually empty).
pub fn build_add_genius_playlist_edit_body(
    edit: &AddGeniusPlaylistEdit,
) -> Result<Vec<u8>, CloudSyncError> {
    if edit.name.trim().is_empty() {
        return Err(dmap_error("empty station name"));
    }
    if edit.seed_cloud_ids.is_empty() {
        return Err(dmap_error("no Genius seed"));
    }
    if edit.seed_cloud_ids.contains(&0) {
        return Err(dmap_error("Genius seed with cloud ID zero"));
    }

    let mut item = vec![dmap_text(b"minm", &edit.name), dmap_byte(b"aePK", 3)];
    if let Some(value) = edit.special_playlist {
        item.push(dmap_byte(b"aePs", value));
    }
    if let Some(value) = edit.special_playlist_flags {
        item.push(dmap_byte(b"aePr", value));
    }
    item.push(dmap_element(b"aePD", genius_playlist_data(edit)?));
    item.push(dmap_container(
        b"aeGS",
        edit.seed_cloud_ids
            .iter()
            .map(|id| dmap_u32(b"miid", *id))
            .collect(),
    ));
    item.push(dmap_container(
        b"mida",
        edit.item_cloud_ids
            .iter()
            .map(|id| dmap_u32(b"miid", *id))
            .collect(),
    ));

    let mut envelope = Vec::new();
    if let Some(timestamp) = edit.timestamp.filter(|value| *value < 0x8000_0000) {
        envelope.push(dmap_u32(b"mstc", timestamp));
    }
    envelope.push(dmap_u32(b"mlid", edit.session_id));
    envelope.push(dmap_u32(b"musr", edit.revision));
    for (tag, value) in [(b"ajFA", edit.aj_fa), (b"ajFL", edit.aj_fl)] {
        if let Some(value) = value {
            if value != 1 && value != 2 {
                return Err(dmap_error(format!(
                    "invalid flag {}: expected 1 or 2",
                    String::from_utf8_lossy(tag)
                )));
            }
            envelope.push(dmap_byte(tag, value));
        }
    }
    envelope.push(dmap_byte(b"mikd", 1));
    envelope.push(dmap_container(b"mlcl", vec![dmap_container(b"mlit", item)]));
    Ok(dmap_container(b"meba", envelope))
}

/// A `DeletePlaylists` request (`mebr`) with the cloud IDs of the playlists.
///
/// The native client writes the IDs as `miid` elements directly inside `mida`, without
/// wrapping them in an `mlit` list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletePlaylistsEdit {
    pub revision: u32,
    pub session_id: u32,
    pub timestamp: Option<u32>,
    pub aj_fa: Option<u8>,
    pub aj_fl: Option<u8>,
    pub cloud_ids: Vec<u32>,
}

impl DeletePlaylistsEdit {
    pub fn new(cloud_id: u32) -> Self {
        Self {
            revision: 0,
            session_id: 0,
            timestamp: None,
            aj_fa: None,
            aj_fl: None,
            cloud_ids: vec![cloud_id],
        }
    }
}

/// Serializes the common envelope and the `mida` tracker of the native edit.
pub fn build_delete_playlists_edit_body(
    edit: &DeletePlaylistsEdit,
) -> Result<Vec<u8>, CloudSyncError> {
    if edit.cloud_ids.is_empty() {
        return Err(dmap_error("no playlist to delete"));
    }
    let mut envelope = Vec::new();
    if let Some(timestamp) = edit.timestamp.filter(|value| *value < 0x8000_0000) {
        envelope.push(dmap_u32(b"mstc", timestamp));
    }
    envelope.push(dmap_u32(b"mlid", edit.session_id));
    envelope.push(dmap_u32(b"musr", edit.revision));
    for (tag, value) in [(b"ajFA", edit.aj_fa), (b"ajFL", edit.aj_fl)] {
        if let Some(value) = value {
            if value != 1 && value != 2 {
                return Err(dmap_error(format!(
                    "invalid flag {}: expected 1 or 2",
                    String::from_utf8_lossy(tag)
                )));
            }
            envelope.push(dmap_byte(tag, value));
        }
    }
    // DeletePlaylists uses mikd=1 and a flat list of miid in mida.
    envelope.push(dmap_byte(b"mikd", 1));
    envelope.push(dmap_container(
        b"mida",
        edit.cloud_ids
            .iter()
            .map(|cloud_id| dmap_u32(b"miid", *cloud_id))
            .collect(),
    ));
    Ok(dmap_container(b"mebr", envelope))
}

/// Explicit change to the metadata of one track, for `ChangeTracks`.
///
/// `None` fields aren't written. The order follows the three native descriptor tables;
/// there is no automatic change detection as in the official client.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackMetadataEdit {
    pub cloud_id: u32,
    pub title: Option<String>,
    pub album: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub composer: Option<String>,
    pub grouping: Option<String>,
    pub genre: Option<String>,
    pub year: Option<u16>,
    /// UInt32 source: the native writer caps it at `0xffff`.
    pub track_number: Option<u32>,
    pub track_count: Option<u16>,
    pub disc_number: Option<u16>,
    pub disc_count: Option<u16>,
    /// UInt16 source: the native writer caps it at `0xff`.
    pub rating: Option<u16>,
    pub bpm: Option<u16>,
    pub play_count: Option<u32>,
    /// Separate value of `ashp`; give it together with `play_count` to follow the native
    /// special path of play data.
    pub has_been_played: Option<bool>,
    pub comment: Option<String>,
    pub sort_title: Option<String>,
    pub sort_artist: Option<String>,
    pub sort_album_artist: Option<String>,
    pub sort_album: Option<String>,
    pub sort_composer: Option<String>,
    pub sort_series_name: Option<String>,
    pub compilation: Option<bool>,
    /// Start and end of playback, in milliseconds; 0 = not set.
    pub start_ms: Option<u32>,
    pub stop_ms: Option<u32>,
    /// Da -100 a 100.
    pub volume_adjust: Option<i8>,
    /// See [`crate::track_tags::equalizer_tag`].
    pub equalizer: Option<String>,
    pub skip_when_shuffling: Option<bool>,
    pub remember_position: Option<bool>,
    pub use_work_name: Option<bool>,
    pub show_composer: Option<bool>,
}

impl TrackMetadataEdit {
    pub fn new(cloud_id: u32) -> Self {
        Self {
            cloud_id,
            ..Self::default()
        }
    }

    /// True if there is no field to write.
    pub fn is_empty(&self) -> bool {
        self.dmap_fields().is_empty()
    }

    fn dmap_fields(&self) -> Vec<Vec<u8>> {
        let mut fields = Vec::new();
        macro_rules! text {
            ($field:ident, $tag:expr) => {
                if let Some(value) = &self.$field {
                    fields.push(dmap_text($tag, value));
                }
            };
        }
        macro_rules! u16_field {
            ($field:ident, $tag:expr) => {
                if let Some(value) = self.$field {
                    fields.push(dmap_u16($tag, value));
                }
            };
        }

        macro_rules! flag {
            ($field:ident, $tag:expr) => {
                if let Some(value) = self.$field {
                    fields.push(dmap_byte($tag, u8::from(value)));
                }
            };
        }
        macro_rules! u32_field {
            ($field:ident, $tag:expr) => {
                if let Some(value) = self.$field {
                    fields.push(dmap_u32($tag, value));
                }
            };
        }

        // Table 0, in the order of the binary records.
        text!(album, b"asal");
        text!(artist, b"asar");
        text!(comment, b"ascm");
        flag!(compilation, b"asco");
        text!(composer, b"ascp");
        u16_field!(disc_count, b"asdc");
        u16_field!(disc_number, b"asdn");
        text!(equalizer, b"aseq");
        text!(genre, b"asgn");
        if let Some(value) = self.volume_adjust {
            fields.push(dmap_element(b"asrv", value.to_be_bytes().to_vec()));
        }
        u32_field!(start_ms, b"asst");
        u32_field!(stop_ms, b"assp");
        u16_field!(track_count, b"astc");
        if let Some(value) = self.track_number {
            fields.push(dmap_u16(b"astn", value.min(u16::MAX as u32) as u16));
        }
        if let Some(value) = self.rating {
            fields.push(dmap_byte(b"asur", value.min(u8::MAX as u16) as u8));
        }
        u16_field!(year, b"asyr");
        text!(title, b"minm");
        u16_field!(bpm, b"asbt");
        text!(grouping, b"agrp");
        text!(album_artist, b"asaa");

        // Table 1. `ashp` comes before the sort fields; `aspc` is further on in the same
        // table, as in the native descriptors.
        if let Some(value) = self.has_been_played {
            fields.push(dmap_byte(b"ashp", u8::from(value)));
        }
        text!(sort_title, b"assn");
        text!(sort_artist, b"assa");
        text!(sort_album_artist, b"assl");
        text!(sort_album, b"assu");
        text!(sort_composer, b"assc");
        text!(sort_series_name, b"asss");
        flag!(remember_position, b"asbk");
        u32_field!(play_count, b"aspc");

        // Table 2.
        flag!(skip_when_shuffling, b"ases");
        flag!(show_composer, b"ajcA");
        flag!(use_work_name, b"ajuw");
        fields
    }
}

/// Envelope of a `ChangeTracks` request (`mebs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeTracksEdit {
    pub revision: u32,
    pub session_id: u32,
    /// Raw value for `mstc`; `None`, or a value outside the signed 32-bit range, leaves
    /// the field out. The caller converts the epoch, as in the native client.
    pub timestamp: Option<u32>,
    /// Allowed flag values: only 1 or 2.
    pub aj_fa: Option<u8>,
    pub aj_fl: Option<u8>,
    pub tracks: Vec<TrackMetadataEdit>,
}

/// Serializes the `mebs` DMAP body of a ChangeTracks request.
///
/// The root and the order of the outer fields follow the official client. This builder
/// does no networking and doesn't make up fields the editor didn't give; in particular
/// it doesn't add `ashp` when only `play_count` is set.
pub fn build_change_tracks_edit_body(edit: &ChangeTracksEdit) -> Result<Vec<u8>, CloudSyncError> {
    if edit.tracks.is_empty() {
        return Err(dmap_error("no track to serialize"));
    }

    let mut items = Vec::new();
    for track in &edit.tracks {
        let mut fields = vec![dmap_u32(b"miid", track.cloud_id)];
        fields.extend(track.dmap_fields());
        items.push(dmap_container(b"mlit", fields));
    }

    let mut envelope = Vec::new();
    if let Some(timestamp) = edit.timestamp.filter(|value| *value < 0x8000_0000) {
        envelope.push(dmap_u32(b"mstc", timestamp));
    }
    envelope.push(dmap_u32(b"mlid", edit.session_id));
    envelope.push(dmap_u32(b"musr", edit.revision));
    for (tag, value) in [(b"ajFA", edit.aj_fa), (b"ajFL", edit.aj_fl)] {
        if let Some(value) = value {
            if value != 1 && value != 2 {
                return Err(dmap_error(format!(
                    "invalid flag {}: expected 1 or 2",
                    String::from_utf8_lossy(tag)
                )));
            }
            envelope.push(dmap_byte(tag, value));
        }
    }
    envelope.push(dmap_byte(b"mikd", 2));
    envelope.push(dmap_container(b"mlcl", items));
    Ok(dmap_container(b"mebs", envelope))
}

/// Kind of asset asked of the DAAP cloud service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudAssetRequestType {
    TrackLyrics,
    TrackArtwork,
    PlaylistArtwork,
    ArtistArtwork,
    AlbumArtwork,
}

impl CloudAssetRequestType {
    /// Request code used by `CloudDAAPStoreRequest::GetURL`.
    pub fn request_code(self) -> u32 {
        match self {
            Self::TrackLyrics => 0xfc,
            _ => 0xfa,
        }
    }

    /// DMAP root tag of the request body.
    pub fn request_root_tag(self) -> &'static [u8; 4] {
        match self {
            Self::TrackLyrics => b"ajLi",
            _ => b"aeBA",
        }
    }

    /// DMAP root tag of the answer.
    pub fn response_root_tag(self) -> &'static str {
        match self {
            Self::TrackLyrics => "ajLr",
            _ => "aeBR",
        }
    }

    /// Path relative to the DAAP database.
    pub fn path(self, database: u32) -> String {
        match self {
            Self::TrackLyrics => format!("/databases/{database}/extra_data/cloud-lyrics-info"),
            _ => format!("/databases/{database}/extra_data/cloud-artwork-info"),
        }
    }

    fn media_kind(self) -> u8 {
        match self {
            Self::TrackLyrics | Self::TrackArtwork => 2,
            Self::PlaylistArtwork => 1,
            Self::ArtistArtwork => 6,
            Self::AlbumArtwork => 7,
        }
    }
}

/// Identifier of an asset in the `cloud-*-info` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudAssetInfo {
    /// 32-bit Cloud/Saga ID (`miid`).
    SagaId(u32),
    /// 64-bit purchase ID (`mild`).
    PurchaseId(u64),
    /// Artist ID (`arid`).
    ArtistId(String),
    /// Album ID (`ajAi`).
    AlbumId(String),
}

/// Serializes the native body of a `cloud-artwork-info` or `cloud-lyrics-info` request.
/// Identifiers are separate elements inside `mida`, as in the official client, without
/// an `mlit` around them.
///
/// `timestamp_unix` is in Unix seconds. The native client converts
/// `CFAbsoluteTimeGetCurrent()` with the 1904→2001 constant (`3061152000`) and the
/// caller subtracts `2082844800`: the result is Unix time. As in the native writer,
/// `mstc` is left out when it doesn't fit in signed 32 bits.
pub fn build_cloud_asset_info_body(
    request_type: CloudAssetRequestType,
    assets: &[CloudAssetInfo],
    timestamp_unix: u64,
) -> Result<Vec<u8>, CloudSyncError> {
    if assets.is_empty() {
        return Err(dmap_error("no asset to ask for"));
    }
    let timestamp = u32::try_from(timestamp_unix)
        .ok()
        .filter(|value| *value < 0x8000_0000);
    let mut items = Vec::new();
    for asset in assets {
        items.push(match asset {
            CloudAssetInfo::SagaId(id) => dmap_u32(b"miid", *id),
            CloudAssetInfo::PurchaseId(id) => dmap_u64(b"mild", *id),
            CloudAssetInfo::ArtistId(id) => dmap_text(b"arid", id),
            CloudAssetInfo::AlbumId(id) => dmap_text(b"ajAi", id),
        });
    }
    let mut fields = Vec::new();
    if let Some(timestamp) = timestamp {
        fields.push(dmap_u32(b"mstc", timestamp));
    }
    fields.push(dmap_byte(b"mikd", request_type.media_kind()));
    fields.push(dmap_container(b"mida", items));
    Ok(dmap_container(request_type.request_root_tag(), fields))
}

/// An entry of the `cloud-*-info` answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudAssetInfoEntry {
    pub cloud_id: Option<u32>,
    pub purchase_id: Option<u64>,
    /// Text identifier (`aeAI`, `ajAi` or `arid`).
    pub identifier: Option<String>,
    pub status: u32,
    /// `mdcl` dictionary, in order of appearance (`mdky`/`mdvl`).
    pub dictionary: Vec<(String, String)>,
}

/// Whole answer to an asset information request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudAssetInfoResponse {
    pub status: u32,
    pub entries: Vec<CloudAssetInfoEntry>,
}

/// Reads the `mdcl` DMAP dictionary. The tag of the key is `mdky` (not `mkdy`); keys and
/// values are UTF-8 strings in the native client.
pub fn parse_dmap_dictionary(node: &DmapNode) -> Result<Vec<(String, String)>, CloudSyncError> {
    if node.tag != "mdcl" {
        return Err(dmap_error("the node is not an mdcl dictionary"));
    }
    let mut result = Vec::new();
    let mut key: Option<String> = None;
    for child in &node.children {
        match child.tag.as_str() {
            "mdky" => {
                if key.is_some() {
                    return Err(dmap_error("mdky key without mdvl"));
                }
                key = Some(
                    String::from_utf8(child.payload.clone())
                        .map_err(|_| dmap_error("mdky key is not UTF-8"))?,
                );
            }
            "mdvl" => {
                let key = key
                    .take()
                    .ok_or_else(|| dmap_error("mdvl value without mdky key"))?;
                let value = String::from_utf8(child.payload.clone())
                    .map_err(|_| dmap_error("mdvl value is not UTF-8"))?;
                result.push((key, value));
            }
            _ => {}
        }
    }
    if key.is_some() {
        return Err(dmap_error("mdky key without mdvl value"));
    }
    Ok(result)
}

/// Parses the native `aeBR`/`ajLr` answer, with its status and the dictionaries of the
/// assets. It does no networking.
pub fn parse_cloud_asset_info_response(
    request_type: CloudAssetRequestType,
    data: &[u8],
) -> Result<CloudAssetInfoResponse, CloudSyncError> {
    let root = one_root(parse_dmap(data)?, request_type.response_root_tag())?;
    let status = required_u32(&root, "mstt")?;
    let mut entries = Vec::new();
    for item in list_items(&root)? {
        let cloud_id = item.child("miid").and_then(DmapNode::u32);
        let purchase_id = item.child("mild").and_then(DmapNode::u64);
        let identifier = ["aeAI", "ajAi", "arid"]
            .iter()
            .find_map(|tag| item.child(tag).map(DmapNode::text));
        let item_status = required_u32(item, "mstt")?;
        let dictionary = match item.child("mdcl") {
            Some(node) => parse_dmap_dictionary(node)?,
            None => Vec::new(),
        };
        entries.push(CloudAssetInfoEntry {
            cloud_id,
            purchase_id,
            identifier,
            status: item_status,
            dictionary,
        });
    }
    Ok(CloudAssetInfoResponse { status, entries })
}

fn value_preview(node: &DmapNode) -> String {
    if let Some(value) = node.u32() {
        return format!("{value} (0x{value:08x})");
    }
    let text = node.text();
    if !text.is_empty() && text.chars().all(|character| !character.is_control()) {
        return text.chars().take(180).collect();
    }
    let mut hex = node
        .payload
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    if hex.len() > 360 {
        hex.truncate(360);
        hex.push('…');
    }
    hex
}

fn format_node(node: &DmapNode, depth: usize, out: &mut String) {
    let indent = "  ".repeat(depth);
    if node.children.is_empty() {
        out.push_str(&format!(
            "{indent}{} [{}]={}\n",
            node.tag,
            node.payload.len(),
            value_preview(node)
        ));
        return;
    }
    out.push_str(&format!(
        "{indent}{} container[{}]\n",
        node.tag,
        node.payload.len()
    ));
    for child in &node.children {
        format_node(child, depth + 1, out);
    }
}

fn format_dmap(bytes: &[u8]) -> String {
    match parse_dmap(bytes) {
        Ok(nodes) => {
            let mut out = String::new();
            for node in &nodes {
                format_node(node, 0, &mut out);
            }
            out
        }
        Err(error) => format!(
            "DMAP can't be parsed: {error}\nhex: {}\n",
            bytes
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        ),
    }
}

async fn attempt(
    client: &DaapClient,
    label: &str,
    path: &str,
    fields: Vec<(&str, String)>,
) -> String {
    let body = encode_form(&fields);
    if let Ok(directory) = std::env::var("AM_DAAP_DUMP_DIR") {
        let _ = std::fs::create_dir_all(&directory);
        let _ = std::fs::write(format!("{directory}/{label}-request.bin"), &body);
    }
    match client.post_form(path, &fields).await {
        Ok(response) => {
            if let Ok(directory) = std::env::var("AM_DAAP_DUMP_DIR") {
                let _ = std::fs::create_dir_all(&directory);
                let _ = std::fs::write(format!("{directory}/{label}-response.bin"), &response);
            }
            let mut formatted = format_dmap(&response);
            if formatted.len() > 16_000 {
                formatted.truncate(16_000);
                formatted.push_str("\n… output cut …\n");
            }
            format!("=== {label} {path} ===\n{formatted}")
        }
        Err(error) => format!("=== {label} {path} ===\nERRORE: {error}\n"),
    }
}

/// Read-only probe: handshake, update, playlists, songs and pins.
///
/// Answers are printed as a DMAP tree. If `AM_DAAP_DUMP_DIR` is set, requests and
/// answers are also saved there.
pub async fn probe(data_dir: &Path) -> Result<String, CloudSyncError> {
    let client = DaapClient::connect(data_dir).await?;
    let mut report = format!(
        "DAAP base: {}\nCUID len: {}\nSAP: {}\n",
        client.base,
        client.cuid.len(),
        client.connection.sap.is_some()
    );
    report.push_str(
        &attempt(
            &client,
            "server-info",
            "/server-info",
            vec![("session-id", "0".to_string())],
        )
        .await,
    );
    report.push('\n');
    report.push_str(
        &attempt(
            &client,
            "update",
            "/update",
            vec![("session-id", "0".to_string())],
        )
        .await,
    );
    report.push('\n');
    report.push_str(
        &attempt(
            &client,
            "containers-full",
            "/databases/1/containers",
            vec![
                ("session-id", "0".to_string()),
                ("revision-number", "1".to_string()),
                ("delta", "0".to_string()),
                ("meta", CONTAINERS_META.to_string()),
            ],
        )
        .await,
    );
    report.push('\n');
    report.push_str(
        &attempt(
            &client,
            "items-full",
            "/databases/1/items",
            vec![
                ("session-id", "0".to_string()),
                ("revision-number", "1".to_string()),
                ("delta", "0".to_string()),
                ("type", "music".to_string()),
                ("meta", "all".to_string()),
            ],
        )
        .await,
    );
    report.push('\n');
    report.push_str(
        &attempt(
            &client,
            "pins-full",
            "/databases/1/pins",
            vec![
                ("session-id", "0".to_string()),
                ("revision-number", "1".to_string()),
                ("type", "music".to_string()),
                ("meta", "all".to_string()),
            ],
        )
        .await,
    );
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = tag.to_vec();
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn integer(tag: &[u8; 4], value: u32) -> Vec<u8> {
        element(tag, &value.to_be_bytes())
    }

    #[test]
    fn parses_nested_pin_response() {
        let pin = [
            element(b"ajlp", b"3BA3B928-9406-458C-8A82-C5FDECA8A7F8"),
            integer(b"ajtp", 3),
            element(b"mikd", &[1]),
            integer(b"miid", 256_000_777),
        ]
        .concat();
        let list = element(b"mlcl", &element(b"mlit", &pin));
        let response = element(b"ajnr", &[integer(b"mstt", 200), list].concat());
        let nodes = parse_dmap(&response).expect("pin DMAP");
        let root = &nodes[0];
        assert_eq!(root.tag, "ajnr");
        let list = root.child("mlcl").expect("list");
        let item = list.child("mlit").expect("item");
        assert_eq!(
            item.child("miid").and_then(DmapNode::u32),
            Some(256_000_777)
        );
        assert_eq!(
            item.child("ajlp").map(DmapNode::text).as_deref(),
            Some("3BA3B928-9406-458C-8A82-C5FDECA8A7F8")
        );
    }

    #[test]
    fn cloud_asset_request_uses_native_flat_mida_and_unix_mstc() {
        let body = build_cloud_asset_info_body(
            CloudAssetRequestType::TrackArtwork,
            &[
                CloudAssetInfo::SagaId(0x0102_0304),
                CloudAssetInfo::PurchaseId(0x0102_0304_0506_0708),
            ],
            1_700_000_000,
        )
        .expect("asset request");
        let roots = parse_dmap(&body).expect("request DMAP");
        let root = &roots[0];
        assert_eq!(root.tag, "aeBA");
        assert_eq!(
            root.child("mstc").and_then(DmapNode::u32),
            Some(1_700_000_000)
        );
        assert_eq!(
            root.child("mikd")
                .and_then(|node| node.payload.first().copied()),
            Some(2)
        );
        let items = root.child("mida").expect("mida");
        assert_eq!(items.children.len(), 2);
        assert_eq!(items.children[0].tag, "miid");
        assert_eq!(items.children[0].u32(), Some(0x0102_0304));
        assert_eq!(items.children[1].tag, "mild");
        assert_eq!(items.children[1].u64(), Some(0x0102_0304_0506_0708));
        assert_eq!(
            CloudAssetRequestType::TrackLyrics.path(1),
            "/databases/1/extra_data/cloud-lyrics-info"
        );

        let late_body = build_cloud_asset_info_body(
            CloudAssetRequestType::TrackArtwork,
            &[CloudAssetInfo::SagaId(1)],
            0x8000_0000,
        )
        .expect("late asset request");
        let late_roots = parse_dmap(&late_body).expect("late asset DMAP");
        assert!(late_roots[0].child("mstc").is_none());
    }

    #[test]
    fn cloud_asset_response_reads_status_and_mdcl_dictionary() {
        let dictionary = element(
            b"mdcl",
            &[
                element(b"mdky", b"upload-info"),
                element(b"mdvl", b"descriptor"),
            ]
            .concat(),
        );
        let item = element(
            b"mlit",
            &[
                integer(b"miid", 42),
                element(b"aeAI", b"asset-key"),
                integer(b"mstt", 200),
                dictionary,
            ]
            .concat(),
        );
        let response = element(
            b"aeBR",
            &[integer(b"mstt", 200), element(b"mlcl", &item)].concat(),
        );
        let parsed =
            parse_cloud_asset_info_response(CloudAssetRequestType::TrackArtwork, &response)
                .expect("asset response");
        assert_eq!(parsed.status, 200);
        assert_eq!(parsed.entries.len(), 1);
        let entry = &parsed.entries[0];
        assert_eq!(entry.cloud_id, Some(42));
        assert_eq!(entry.identifier.as_deref(), Some("asset-key"));
        assert_eq!(entry.status, 200);
        assert_eq!(
            entry.dictionary,
            vec![("upload-info".to_string(), "descriptor".to_string())]
        );
    }

    #[test]
    fn change_tracks_body_uses_native_envelope_and_descriptor_order() {
        let mut track = TrackMetadataEdit::new(0x0102_0304);
        track.album = Some("Album".into());
        track.artist = Some("Artist".into());
        track.comment = Some("Comment".into());
        track.composer = Some("Composer".into());
        track.disc_count = Some(2);
        track.disc_number = Some(1);
        track.genre = Some("Hip-Hop/Rap".into());
        track.track_count = Some(12);
        track.track_number = Some(70_000);
        track.rating = Some(300);
        track.year = Some(2024);
        track.title = Some("Café".into());
        track.bpm = Some(128);
        track.grouping = Some("Grouping".into());
        track.album_artist = Some("Album Artist".into());
        track.has_been_played = Some(true);
        track.sort_title = Some("Sort Title".into());
        track.sort_artist = Some("Sort Artist".into());
        track.sort_album_artist = Some("Sort Album Artist".into());
        track.sort_album = Some("Sort Album".into());
        track.sort_composer = Some("Sort Composer".into());
        track.sort_series_name = Some("Sort Series".into());
        track.play_count = Some(7);
        let edit = ChangeTracksEdit {
            revision: 0x0102_0304,
            session_id: 0x0506_0708,
            timestamp: Some(0x1112_1314),
            aj_fa: Some(1),
            aj_fl: Some(2),
            tracks: vec![track],
        };
        let body = build_change_tracks_edit_body(&edit).expect("ChangeTracks body");
        let roots = parse_dmap(&body).expect("ChangeTracks DMAP");
        assert_eq!(roots.len(), 1);
        let root = &roots[0];
        assert_eq!(root.tag, "mebs");
        let envelope_tags: Vec<_> = root.children.iter().map(|node| node.tag.as_str()).collect();
        assert_eq!(
            envelope_tags,
            vec!["mstc", "mlid", "musr", "ajFA", "ajFL", "mikd", "mlcl"]
        );
        assert_eq!(
            root.child("mstc").and_then(DmapNode::u32),
            Some(0x1112_1314)
        );
        assert_eq!(
            root.child("mlid").and_then(DmapNode::u32),
            Some(0x0506_0708)
        );
        assert_eq!(
            root.child("musr").and_then(DmapNode::u32),
            Some(0x0102_0304)
        );
        assert_eq!(
            root.child("mikd")
                .and_then(|node| node.payload.first().copied()),
            Some(2)
        );

        let list = root.child("mlcl").expect("mlcl");
        assert_eq!(list.children.len(), 1);
        let item = &list.children[0];
        assert_eq!(item.tag, "mlit");
        let item_tags: Vec<_> = item.children.iter().map(|node| node.tag.as_str()).collect();
        assert_eq!(
            item_tags,
            vec![
                "miid", "asal", "asar", "ascm", "ascp", "asdc", "asdn", "asgn", "astc", "astn",
                "asur", "asyr", "minm", "asbt", "agrp", "asaa", "ashp", "assn", "assa", "assl",
                "assu", "assc", "asss", "aspc",
            ]
        );
        assert_eq!(
            item.child("miid").and_then(DmapNode::u32),
            Some(0x0102_0304)
        );
        assert_eq!(
            item.child("astn").map(|node| node.payload.clone()),
            Some(vec![0xff, 0xff])
        );
        assert_eq!(
            item.child("asur").map(|node| node.payload.clone()),
            Some(vec![0xff])
        );
        assert_eq!(
            item.child("asyr").map(|node| node.payload.clone()),
            Some(2024u16.to_be_bytes().to_vec())
        );
        assert_eq!(
            item.child("minm").map(DmapNode::text).as_deref(),
            Some("Café")
        );
        assert_eq!(
            item.child("ashp").map(|node| node.payload.clone()),
            Some(vec![1])
        );
        assert_eq!(item.child("aspc").and_then(DmapNode::u32), Some(7));
    }

    #[test]
    fn change_tracks_optional_fields_and_play_count_are_explicit() {
        let edit = ChangeTracksEdit {
            revision: 10,
            session_id: 20,
            timestamp: None,
            aj_fa: None,
            aj_fl: None,
            tracks: vec![TrackMetadataEdit::new(42)],
        };
        let body = build_change_tracks_edit_body(&edit).expect("minimal ChangeTracks");
        let roots = parse_dmap(&body).expect("minimal DMAP");
        let tags: Vec<_> = roots[0]
            .children
            .iter()
            .map(|node| node.tag.as_str())
            .collect();
        assert_eq!(tags, vec!["mlid", "musr", "mikd", "mlcl"]);

        let mut late = edit.clone();
        late.timestamp = Some(0x8000_0000);
        let late_body = build_change_tracks_edit_body(&late).expect("late ChangeTracks");
        let late_roots = parse_dmap(&late_body).expect("late ChangeTracks DMAP");
        assert!(late_roots[0].child("mstc").is_none());

        let mut invalid = edit.clone();
        invalid.aj_fa = Some(3);
        assert!(build_change_tracks_edit_body(&invalid).is_err());
        let mut empty = edit.clone();
        empty.tracks.clear();
        assert!(build_change_tracks_edit_body(&empty).is_err());

        let mut play_only = TrackMetadataEdit::new(42);
        play_only.play_count = Some(9);
        let edit = ChangeTracksEdit {
            tracks: vec![play_only],
            ..edit
        };
        let body = build_change_tracks_edit_body(&edit).expect("play count only");
        let roots = parse_dmap(&body).expect("play count DMAP");
        let item = &roots[0].child("mlcl").expect("mlcl").children[0];
        assert!(item.child("ashp").is_none());
        assert_eq!(item.child("aspc").and_then(DmapNode::u32), Some(9));
    }

    #[test]
    fn form_encoding_matches_daap_meta() {
        let body = encode_form(&[("meta", "dmap.itemid,dmap.itemname".to_string())]);
        assert_eq!(body, b"meta=dmap.itemid%2Cdmap.itemname");
    }

    #[test]
    fn rejects_truncated_dmap() {
        assert!(parse_dmap(b"miid\0\0").is_err());
    }

    fn playlist() -> PlaylistRef {
        PlaylistRef {
            id: "p.vMO5Bq8ugEmDLYr".to_string(),
            name: "upload".to_string(),
            cloud_id: 256_001_809,
            persistent_id: 256_001_809,
            catalog_id: Some("pl.u-pMyl1DaFW7EkeM2".to_string()),
            kind: 1,
            genius_seed_cloud_ids: Vec::new(),
        }
    }

    fn decode_hex(value: &str) -> Vec<u8> {
        (0..value.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&value[index..index + 2], 16).expect("hex"))
            .collect()
    }

    #[test]
    fn matches_real_native_append_and_delete_captures() {
        let mut playlist = playlist();
        playlist.id = "p.B0A8vrlcxkmKlEM".to_string();
        playlist.name = "TikTok Songs".to_string();
        playlist.cloud_id = 256_001_025;
        playlist.persistent_id = 256_001_025;
        playlist.catalog_id = None;

        let append = PinEdit::append(playlist.clone(), "F9B70D81-A781-4D2D-BD29-C020773BC181");
        let body =
            build_pin_edit_body(&[append], 0x0131_3526, 0x6b26_d941).expect("append captured");
        let expected_append = decode_hex(concat!(
            "616a6e65000000816d737463000000046b26d941",
            "6d6c696400000004000000006d7573720000000401313526",
            "6d62636c00000055616a6e610000004d6d696964000000040f424401",
            "6d696b640000000101616a6c700000002446394237304438312d413738312d344432442d",
            "424432392d433032303737334243313831616a74700000000400000003"
        ));
        assert_eq!(
            body, expected_append,
            "append DMAP differs from the capture"
        );

        let delete = PinEdit::delete(playlist);
        let body =
            build_pin_edit_body(&[delete], 0x0131_3527, 0x6b26_d945).expect("delete captured");
        let expected_delete = decode_hex(concat!(
            "616a6e65000000496d737463000000046b26d945",
            "6d6c696400000004000000006d7573720000000401313527",
            "6d62636c0000001d616a6e64000000156d696964000000040f424401",
            "6d696b640000000101"
        ));
        assert_eq!(
            body, expected_delete,
            "delete DMAP differs from the capture"
        );
    }

    #[test]
    fn matches_real_native_move_captures() {
        let mut playlist = playlist();
        playlist.id = "p.B0A8vrlcxkmKlEM".to_string();
        playlist.name = "TikTok Songs".to_string();
        playlist.cloud_id = 256_001_025;
        playlist.persistent_id = 256_001_025;
        playlist.catalog_id = None;

        let after = PinEdit::move_after(
            playlist.clone(),
            "C510DD9C-D7B5-4029-8F66-12B96C77041F",
            "9484AC4F-0B60-4D0A-899B-07307424458A",
        );
        let body =
            build_pin_edit_body(&[after], 0x0131_352a, 0x6b26_d9d2).expect("move after captured");
        let expected_after = decode_hex(concat!(
            "616a6e65000000a16d737463000000046b26d9d2",
            "6d6c696400000004000000006d757372000000040131352a",
            "6d62636c00000075616a6e6d0000006d6d696964000000040f424401",
            "6d696b640000000101616a6c700000002443353130444439432d443742352d343032392d384636362d",
            "313242393643373730343146616a6c690000002439343834414334462d304236302d344430412d",
            "383939422d303733303734323434353841"
        ));
        assert_eq!(
            body, expected_after,
            "move after DMAP differs from the capture"
        );

        let top = PinEdit::move_to_top(playlist, "25084C30-E4E4-4DE1-97BA-97084D997BC5");
        let body =
            build_pin_edit_body(&[top], 0x0131_352a, 0x6b26_d9d4).expect("move top captured");
        let expected_top = decode_hex(concat!(
            "616a6e65000000816d737463000000046b26d9d4",
            "6d6c696400000004000000006d757372000000040131352a",
            "6d62636c00000055616a6e6d0000004d6d696964000000040f424401",
            "6d696b640000000101616a6c700000002432353038344333302d453445342d344445312d",
            "393742412d393730383444393937424335616a70740000000400000001"
        ));
        assert_eq!(body, expected_top, "move top DMAP differs from the capture");
    }

    #[test]
    fn writes_native_append_delete_and_move_envelopes() {
        let playlist = playlist();
        let edits = vec![
            PinEdit::append(playlist.clone(), "5a1c1bdc-af43-44d8-98e7-080d8ece60d3"),
            PinEdit::delete(playlist.clone()),
            PinEdit::move_to_top(playlist.clone(), "3BA3B928-9406-458C-8A82-C5FDECA8A7F8"),
            PinEdit::move_after(
                playlist.clone(),
                "9484AC4F-0B60-4D0A-899B-07307424458A",
                "3BA3B928-9406-458C-8A82-C5FDECA8A7F8",
            ),
        ];
        let body = build_pin_edit_body(&edits, 20_002_082, 1_797_677_095).expect("body");
        let root = one_root(parse_dmap(&body).expect("parse"), "ajne").expect("root");
        assert_eq!(
            root.child("mstc").and_then(DmapNode::u32),
            Some(1_797_677_095)
        );
        assert_eq!(root.child("mlid").and_then(DmapNode::u32), Some(0));
        assert_eq!(root.child("musr").and_then(DmapNode::u32), Some(20_002_082));
        let tracker = root.child("mbcl").expect("tracker");
        let tags: Vec<&str> = tracker
            .children
            .iter()
            .map(|node| node.tag.as_str())
            .collect();
        assert_eq!(tags, ["ajna", "ajnd", "ajnm", "ajnm"]);
        let append = &tracker.children[0];
        assert_eq!(
            append.child("miid").and_then(DmapNode::u32),
            Some(256_001_809)
        );
        assert_eq!(
            append
                .child("mikd")
                .and_then(|node| node.payload.first().copied()),
            Some(1)
        );
        assert_eq!(append.child("ajtp").and_then(DmapNode::u32), Some(3));
        assert_eq!(
            append.child("ajlp").map(DmapNode::text).as_deref(),
            Some("5A1C1BDC-AF43-44D8-98E7-080D8ECE60D3")
        );
        let delete = &tracker.children[1];
        assert!(delete.child("ajlp").is_none());
        assert!(delete.child("ajtp").is_none());
        let top = &tracker.children[2];
        assert_eq!(top.child("ajpt").and_then(DmapNode::u32), Some(1));
        assert!(top.child("ajli").is_none());
        let after = &tracker.children[3];
        assert_eq!(
            after.child("ajli").map(DmapNode::text).as_deref(),
            Some("3BA3B928-9406-458C-8A82-C5FDECA8A7F8")
        );
        assert!(after.child("ajpt").is_none());
    }
    #[test]
    fn delete_playlists_uses_flat_mida_cloud_ids() {
        let mut edit = DeletePlaylistsEdit::new(0x0f42_4401);
        edit.revision = 0x0102_0304;
        edit.session_id = 0x0506_0708;
        edit.timestamp = Some(0x1112_1314);
        edit.cloud_ids.push(42);
        let body = build_delete_playlists_edit_body(&edit).expect("delete body");
        let root = one_root(parse_dmap(&body).expect("parse"), "mebr").expect("root");
        assert_eq!(
            root.child("mstc").and_then(DmapNode::u32),
            Some(0x1112_1314)
        );
        assert_eq!(
            root.child("mlid").and_then(DmapNode::u32),
            Some(0x0506_0708)
        );
        assert_eq!(
            root.child("musr").and_then(DmapNode::u32),
            Some(0x0102_0304)
        );
        assert_eq!(
            root.child("mikd")
                .and_then(|node| node.payload.first().copied()),
            Some(1)
        );
        let tracker = root.child("mida").expect("mida");
        assert!(tracker.child("mlit").is_none());
        let ids: Vec<u32> = tracker
            .children
            .iter()
            .filter(|node| node.tag == "miid")
            .filter_map(DmapNode::u32)
            .collect();
        assert_eq!(ids, [0x0f42_4401, 42]);

        let mut empty = DeletePlaylistsEdit::new(1);
        empty.cloud_ids.clear();
        assert!(build_delete_playlists_edit_body(&empty).is_err());
    }

    #[test]
    fn writes_genius_add_playlists_with_binary_smart_data() {
        let mut edit = AddGeniusPlaylistEdit::new(
            "Test station",
            vec![0x0102_0304, 0x0506_0708],
            native_zero_options_smart_info(),
        );
        edit.revision = 0x0102_0304;
        edit.session_id = 0x0506_0708;
        edit.timestamp = Some(0x1112_1314);
        let body = build_add_genius_playlist_edit_body(&edit).expect("AddPlaylists body");
        let root = one_root(parse_dmap(&body).expect("parse request"), "meba").expect("root");
        assert_eq!(
            root.child("mstc").and_then(DmapNode::u32),
            Some(0x1112_1314)
        );
        assert_eq!(
            root.child("mlid").and_then(DmapNode::u32),
            Some(0x0506_0708)
        );
        assert_eq!(
            root.child("musr").and_then(DmapNode::u32),
            Some(0x0102_0304)
        );
        assert_eq!(
            root.child("mikd")
                .and_then(|node| node.payload.first().copied()),
            Some(1)
        );
        let item = root
            .child("mlcl")
            .and_then(|list| list.child("mlit"))
            .expect("mlit");
        assert_eq!(
            item.child("minm").map(DmapNode::text).as_deref(),
            Some("Test station")
        );
        assert_eq!(
            item.child("aePK")
                .and_then(|node| node.payload.first().copied()),
            Some(3)
        );
        assert_eq!(
            item.child("aePs")
                .and_then(|node| node.payload.first().copied()),
            Some(8)
        );
        assert_eq!(
            item.child("aePr")
                .and_then(|node| node.payload.first().copied()),
            Some(0)
        );
        let seeds: Vec<u32> = item
            .child("aeGS")
            .expect("aeGS")
            .children
            .iter()
            .filter(|node| node.tag == "miid")
            .filter_map(DmapNode::u32)
            .collect();
        assert_eq!(seeds, [0x0102_0304, 0x0506_0708]);
        assert!(item.child("mida").expect("mida").children.is_empty());

        let data = &item.child("aePD").expect("aePD").payload;
        assert!(data.starts_with(b"bplist00"));
        let value = plist::Value::from_reader(std::io::Cursor::new(data)).expect("binary plist");
        let dictionary = value.as_dictionary().expect("dictionary");
        assert_eq!(
            dictionary
                .get("isDefaultSmartPlaylist")
                .and_then(plist::Value::as_boolean),
            Some(false)
        );
        assert_eq!(
            dictionary.get("smartInfo").and_then(plist::Value::as_data),
            Some(native_zero_options_smart_info().as_slice())
        );
        let ids: Vec<u64> = dictionary
            .get("geniusSeedTrackIDs")
            .and_then(plist::Value::as_array)
            .expect("seed array")
            .iter()
            .map(|value| value.as_unsigned_integer().expect("seed integer"))
            .collect();
        assert_eq!(ids, [0x0102_0304, 0x0506_0708]);
    }

    #[test]
    fn genius_add_playlists_rejects_missing_or_invalid_seeds() {
        let mut edit =
            AddGeniusPlaylistEdit::new("Station", Vec::new(), native_zero_options_smart_info());
        assert!(build_add_genius_playlist_edit_body(&edit).is_err());
        edit.seed_cloud_ids.push(0);
        assert!(build_add_genius_playlist_edit_body(&edit).is_err());
        edit.seed_cloud_ids.push(42);
        edit.name.clear();
        assert!(build_add_genius_playlist_edit_body(&edit).is_err());
    }

    #[test]
    fn reads_library_track_ulid_to_cloud_id_mapping() {
        let track = dmap_container(
            b"mlit",
            vec![
                dmap_byte(b"mikd", 2),
                dmap_text(b"ulid", "i.b1JEoQEioxvNL3Q"),
                dmap_text(b"minm", "Needs"),
                dmap_text(b"asar", "Verzache"),
                dmap_text(b"asal", "Needs - Single"),
                dmap_u32(b"astm", 177_479),
                dmap_u16(b"asdn", 1),
                dmap_u16(b"astn", 2),
                dmap_u32(b"miid", 182_857_478),
            ],
        );
        let other = dmap_container(
            b"mlit",
            vec![dmap_byte(b"mikd", 1), dmap_text(b"ulid", "p.other")],
        );
        let bytes = dmap_container(b"adbs", vec![dmap_container(b"mlcl", vec![track, other])]);
        let nodes = parse_dmap(&bytes).expect("library DMAP");
        let tracks = parse_library_tracks(&nodes[0]).expect("library tracks");
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "i.b1JEoQEioxvNL3Q");
        assert_eq!(tracks[0].cloud_id, 182_857_478);
        assert_eq!(tracks[0].artist, "Verzache");
        assert_eq!(tracks[0].album, "Needs - Single");
        assert_eq!(tracks[0].duration_ms, Some(177_479));
        assert_eq!(tracks[0].disc_number, Some(1));
        assert_eq!(tracks[0].track_number, Some(2));
    }

    #[test]
    fn reads_station_item_ids_without_ulid() {
        let first = dmap_container(b"mlit", vec![dmap_byte(b"mikd", 2), dmap_u32(b"miid", 42)]);
        let second = dmap_container(b"mlit", vec![dmap_u32(b"miid", 84)]);
        let bytes = dmap_container(b"apso", vec![dmap_container(b"mlcl", vec![first, second])]);
        let nodes = parse_dmap(&bytes).expect("station DMAP");
        let ids = parse_station_item_cloud_ids(&nodes[0]).expect("station ids");
        assert_eq!(ids, [42, 84]);
    }

    #[test]
    fn reads_genius_kind_and_seed_cloud_ids() {
        let item = dmap_container(
            b"mlit",
            vec![
                dmap_text(b"ulid", "p.station"),
                dmap_text(b"minm", "Test station"),
                dmap_u32(b"miid", 123),
                dmap_byte(b"aePK", 3),
                dmap_container(
                    b"aeGS",
                    vec![dmap_u32(b"miid", 456), dmap_u32(b"miid", 789)],
                ),
            ],
        );
        let root = dmap_container(b"aply", vec![dmap_container(b"mlcl", vec![item])]);
        let nodes = parse_dmap(&root).expect("parse containers");
        let playlists = parse_playlists(&nodes[0]).expect("playlists");
        assert_eq!(playlists.len(), 1);
        assert_eq!(playlists[0].kind, 3);
        assert_eq!(playlists[0].genius_seed_cloud_ids, [456, 789]);
        let snapshot = DaapSnapshot {
            revision: 1,
            playlists,
            pins: Vec::new(),
        };
        assert!(snapshot.station("p.station").is_some());
        assert!(snapshot.stations().next().is_some());
    }
}
