//! UPnP / DLNA and Sonos playback controller.
//!
//! For Sonos speakers, playback uses `x-rincon-queue:<uuid>#0` + `AddURIToQueue`
//! with unique DIDL item IDs so the Sonos app displays full track info and cover art.
//! For generic DLNA renderers, playback uses `SetAVTransportURI` + `SetNextAVTransportURI`.

use super::soap::{
    http_client, resolve_coordinator, soap_action, UpnpDevice, XmlNode, AV_TRANSPORT,
    GROUP_RENDERING_CONTROL, RENDERING_CONTROL,
};
use super::xml::{build_didl, format_timestamp, parse_timestamp, TrackMeta};
use crate::cast::media_server::route_address_for;
use std::net::Ipv4Addr;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TransportState {
    pub state: String,
    pub error_occurred: bool,
    /// A missing RelTime is not evidence that playback jumped back to zero.
    pub position_secs: Option<f64>,
    pub duration_secs: f64,
    pub current_uri: String,
}

impl TransportState {
    fn from_transport_info(info: &XmlNode) -> Self {
        Self {
            state: info
                .first_text("CurrentTransportState")
                .unwrap_or_default()
                .to_string(),
            error_occurred: info
                .first_text("CurrentTransportStatus")
                .is_some_and(|s| s.eq_ignore_ascii_case("ERROR_OCCURRED")),
            ..Self::default()
        }
    }

    fn set_position_info(&mut self, info: &XmlNode) {
        self.position_secs = info
            .first_text("RelTime")
            .and_then(parse_timestamp)
            .filter(|v| v.is_finite() && *v >= 0.0);
        self.duration_secs = info
            .first_text("TrackDuration")
            .and_then(parse_timestamp)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(0.0);
        self.current_uri = info.first_text("TrackURI").unwrap_or("").to_string();
    }
}

pub struct UpnpController {
    client: reqwest::Client,
    device: UpnpDevice,
    local_ip: Ipv4Addr,
    sonos_queue_id: u64,
    queue_owned: bool,
}

impl UpnpController {
    /// An offline renderer for exercising the full local media path in tests.
    #[cfg(test)]
    pub(super) fn loopback(model: &str) -> Self {
        Self {
            client: http_client(),
            device: UpnpDevice {
                id: "test".into(),
                uuid: String::new(),
                name: "Test speaker".into(),
                model: model.into(),
                host: Ipv4Addr::LOCALHOST,
                sonos: false,
                group_members: 1,
                location: String::new(),
                services: Default::default(),
            },
            local_ip: Ipv4Addr::LOCALHOST,
            sonos_queue_id: 0,
            queue_owned: false,
        }
    }

    #[cfg(test)]
    pub(super) fn test_renderer(model: &str, endpoint: std::net::SocketAddr) -> Self {
        use super::soap::UpnpService;
        let mut controller = Self::loopback(model);
        // Route the private test URL to a loopback fixture, keeping LAN validation intact.
        assert!(endpoint.ip().is_loopback());
        controller.client = reqwest::Client::builder()
            .proxy(reqwest::Proxy::http(format!("http://{endpoint}")).unwrap())
            .timeout(std::time::Duration::from_secs(2))
            .build()
            .unwrap();
        controller.device.services.insert(
            "AVTransport".into(),
            UpnpService {
                service_type: AV_TRANSPORT.into(),
                control_url: "http://192.168.1.45/AVTransport".into(),
            },
        );
        controller
    }

    /// Connects to `device` (resolving the Sonos group coordinator if grouped).
    pub async fn connect(device: &UpnpDevice) -> Result<Self, String> {
        let client = http_client();
        let resolved = resolve_coordinator(&client, device).await?;
        let local_ip = route_address_for(resolved.host, 1400)
            .ok_or_else(|| format!("could not determine LAN route to {}", resolved.host))?;
        Ok(Self {
            client,
            device: resolved,
            local_ip,
            sonos_queue_id: 0,
            queue_owned: false,
        })
    }

    pub fn device(&self) -> &UpnpDevice {
        &self.device
    }

    pub fn local_ip(&self) -> Ipv4Addr {
        self.local_ip
    }

    async fn av(
        &self,
        action: &str,
        args: &[(&str, &str)],
    ) -> Result<super::soap::XmlNode, String> {
        let svc = self
            .device
            .services
            .get("AVTransport")
            .ok_or("receiver missing AVTransport service")?;
        let mut full = Vec::with_capacity(args.len() + 1);
        full.push(("InstanceID", "0"));
        full.extend_from_slice(args);
        let stype = if svc.service_type.is_empty() {
            AV_TRANSPORT
        } else {
            &svc.service_type
        };
        soap_action(&self.client, &svc.control_url, stype, action, &full).await
    }

    async fn rc(
        &self,
        action: &str,
        args: &[(&str, &str)],
    ) -> Result<super::soap::XmlNode, String> {
        let (svc, is_group) = if self.device.sonos {
            if let Some(g) = self.device.services.get("GroupRenderingControl") {
                (g, true)
            } else {
                (
                    self.device
                        .services
                        .get("RenderingControl")
                        .ok_or("receiver missing RenderingControl service")?,
                    false,
                )
            }
        } else {
            (
                self.device
                    .services
                    .get("RenderingControl")
                    .ok_or("receiver missing RenderingControl service")?,
                false,
            )
        };

        let mapped_action = if is_group {
            if let Some(rest) = action.strip_prefix("Get") {
                format!("GetGroup{rest}")
            } else if let Some(rest) = action.strip_prefix("Set") {
                format!("SetGroup{rest}")
            } else {
                action.to_string()
            }
        } else {
            action.to_string()
        };

        let mut full = Vec::with_capacity(args.len() + 2);
        full.push(("InstanceID", "0"));
        if !is_group {
            full.push(("Channel", "Master"));
        }
        full.extend_from_slice(args);
        let stype = if !svc.service_type.is_empty() {
            svc.service_type.as_str()
        } else if is_group {
            GROUP_RENDERING_CONTROL
        } else {
            RENDERING_CONTROL
        };
        soap_action(&self.client, &svc.control_url, stype, &mapped_action, &full).await
    }

    /// Loads and starts playing `meta` immediately.
    pub async fn play_track(&mut self, meta: &TrackMeta) -> Result<(), String> {
        if self.device.sonos {
            let _ = self.av("RemoveAllTracksFromQueue", &[]).await;
            self.sonos_queue_id += 1;
            let didl = build_didl(meta, Some(self.sonos_queue_id));
            self.av(
                "AddURIToQueue",
                &[
                    ("EnqueuedURI", &meta.media_url),
                    ("EnqueuedURIMetaData", &didl),
                    ("DesiredFirstTrackNumberEnqueued", "1"),
                    ("EnqueueAsNext", "0"),
                ],
            )
            .await?;
            let queue_uri = format!("x-rincon-queue:{}#0", self.device.uuid);
            self.av(
                "SetAVTransportURI",
                &[("CurrentURI", &queue_uri), ("CurrentURIMetaData", "")],
            )
            .await?;
            let _ = self
                .av("Seek", &[("Unit", "TRACK_NR"), ("Target", "1")])
                .await;
            self.av("Play", &[("Speed", "1")]).await?;
            self.queue_owned = true;
        } else {
            let didl = build_didl(meta, None);
            self.av(
                "SetAVTransportURI",
                &[
                    ("CurrentURI", &meta.media_url),
                    ("CurrentURIMetaData", &didl),
                ],
            )
            .await?;
            self.av("Play", &[("Speed", "1")]).await?;
        }
        Ok(())
    }

    /// Queues the next track for gapless handoff.
    pub async fn queue_next(&mut self, meta: &TrackMeta) -> Result<(), String> {
        if self.device.sonos {
            self.sonos_queue_id += 1;
            let didl = build_didl(meta, Some(self.sonos_queue_id));
            self.av(
                "AddURIToQueue",
                &[
                    ("EnqueuedURI", &meta.media_url),
                    ("EnqueuedURIMetaData", &didl),
                    ("DesiredFirstTrackNumberEnqueued", "0"),
                    ("EnqueueAsNext", "0"),
                ],
            )
            .await?;
        } else {
            let didl = build_didl(meta, None);
            let _ = self
                .av(
                    "SetNextAVTransportURI",
                    &[("NextURI", &meta.media_url), ("NextURIMetaData", &didl)],
                )
                .await;
        }
        Ok(())
    }

    pub async fn pause(&self) -> Result<(), String> {
        self.av("Pause", &[]).await?;
        Ok(())
    }

    pub async fn resume(&self) -> Result<(), String> {
        self.av("Play", &[("Speed", "1")]).await?;
        Ok(())
    }

    pub async fn seek(&self, seconds: u64) -> Result<(), String> {
        let target = format_timestamp(seconds);
        self.av("Seek", &[("Unit", "REL_TIME"), ("Target", &target)])
            .await?;
        Ok(())
    }

    pub async fn stop(&mut self) -> Result<(), String> {
        self.av("Stop", &[]).await?;
        self.queue_owned = false;
        Ok(())
    }

    /// The UA46D6600 rejects SetAVTransportURI with 705 while a song plays.
    /// Stop only the transport: the next MP3 is already on the same HTTP server.
    pub(super) async fn stop_for_replacement(&mut self) -> Result<(), String> {
        use tokio::time::{sleep, timeout, Duration};
        let stop = self.stop().await;
        let idle = timeout(Duration::from_secs(2), async {
            loop {
                let info = self.av("GetTransportInfo", &[]).await.ok()?;
                let state = info.first_text("CurrentTransportState")?;
                if matches!(state, "STOPPED" | "NO_MEDIA_PRESENT") {
                    return Some(());
                }
                sleep(Duration::from_millis(120)).await;
            }
        })
        .await;
        match idle {
            // An already idle renderer may reject a redundant Stop at track end.
            Ok(Some(())) => Ok(()),
            // Use the command result when GetTransportInfo is unsupported.
            Ok(None) => stop,
            Err(_) => stop.and(Err(
                "Stop failed: the TV did not release the previous track in time".into(),
            )),
        }
    }

    pub async fn set_volume(&self, percent: u8) -> Result<(), String> {
        let val = percent.min(100).to_string();
        self.rc("SetVolume", &[("DesiredVolume", &val)]).await?;
        Ok(())
    }

    pub async fn get_volume(&self) -> Result<u8, String> {
        let doc = self.rc("GetVolume", &[]).await?;
        let v = doc
            .first_text("CurrentVolume")
            .and_then(|s| s.parse::<u8>().ok())
            .unwrap_or(100);
        Ok(v.min(100))
    }

    pub async fn poll_state(&self) -> Result<TransportState, String> {
        let tinfo = self.av("GetTransportInfo", &[]).await?;
        let mut state = TransportState::from_transport_info(&tinfo);
        // Once the receiver has unloaded the track it can reject GetPositionInfo.
        // The transport response alone is enough to report the end or an error.
        if !state.error_occurred && !matches!(state.state.as_str(), "STOPPED" | "NO_MEDIA_PRESENT")
        {
            // Some renderers support transport state but not position queries.
            if let Ok(info) = self.av("GetPositionInfo", &[]).await {
                state.set_position_info(&info);
            }
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cast::upnp::soap::parse_xml;

    #[test]
    fn transport_error_survives_without_position_info() {
        let info = parse_xml(
            r#"<GetTransportInfoResponse>
                <CurrentTransportState>STOPPED</CurrentTransportState>
                <CurrentTransportStatus>ERROR_OCCURRED</CurrentTransportStatus>
            </GetTransportInfoResponse>"#,
        )
        .unwrap();
        let state = TransportState::from_transport_info(&info);
        assert!(state.error_occurred);
        assert_eq!(state.state, "STOPPED");
        assert_eq!(state.position_secs, None);
    }

    #[test]
    fn partial_position_info_keeps_playback_state_and_valid_fields() {
        let info = parse_xml("<CurrentTransportState>PLAYING</CurrentTransportState>").unwrap();
        let mut state = TransportState::from_transport_info(&info);
        let position = parse_xml(
            r#"<GetPositionInfoResponse>
                <TrackDuration>NOT_IMPLEMENTED</TrackDuration>
                <RelTime>0:01:02.500</RelTime>
            </GetPositionInfoResponse>"#,
        )
        .unwrap();
        state.set_position_info(&position);
        assert!(!state.error_occurred);
        assert_eq!(state.state, "PLAYING");
        assert_eq!(state.position_secs, Some(62.5));
        assert_eq!(state.duration_secs, 0.0);
        assert!(state.current_uri.is_empty());
        state.set_position_info(&parse_xml("<RelTime>NOT_IMPLEMENTED</RelTime>").unwrap());
        assert_eq!(state.position_secs, None);
        state.set_position_info(&parse_xml("<RelTime>0:00:00</RelTime>").unwrap());
        assert_eq!(state.position_secs, Some(0.0));
    }
}
