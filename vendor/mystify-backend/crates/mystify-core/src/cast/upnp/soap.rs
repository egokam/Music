//! UPnP / DLNA / Sonos XML parsing, device description, SOAP 1.1 calls, and
//! Sonos group coordinator resolution.

use super::xml::{build_soap_envelope, validate_lan_url};
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::time::Duration;

pub const AV_TRANSPORT: &str = "urn:schemas-upnp-org:service:AVTransport:1";
pub const RENDERING_CONTROL: &str = "urn:schemas-upnp-org:service:RenderingControl:1";
pub const ZONE_GROUP_TOPOLOGY: &str = "urn:schemas-upnp-org:service:ZoneGroupTopology:1";
pub const GROUP_RENDERING_CONTROL: &str = "urn:schemas-upnp-org:service:GroupRenderingControl:1";

const MAX_XML_BYTES: usize = 1024 * 1024;
const MAX_XML_DEPTH: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpnpService {
    pub service_type: String,
    pub control_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpnpDevice {
    pub id: String,
    pub uuid: String,
    pub name: String,
    pub model: String,
    pub host: Ipv4Addr,
    pub sonos: bool,
    pub group_members: usize,
    pub location: String,
    pub services: HashMap<String, UpnpService>,
}

impl UpnpDevice {
    /// Match the TV model code from the device description, never a user-assigned name.
    pub fn is_samsung_d_tv(&self) -> bool {
        let model = self.model.trim().as_bytes();
        !self.sonos
            && model.len() >= 9
            && model[0].eq_ignore_ascii_case(&b'U')
            && matches!(model[1].to_ascii_uppercase(), b'A' | b'E' | b'N')
            && model[2..4].iter().all(u8::is_ascii_digit)
            && model[4].eq_ignore_ascii_case(&b'D')
            && model[5..9].iter().all(u8::is_ascii_digit)
            && model.get(9).is_none_or(u8::is_ascii_alphabetic)
            && model[9..].iter().all(u8::is_ascii_alphanumeric)
    }
}

#[derive(Clone, Debug, Default)]
pub struct XmlNode {
    pub name: String,
    pub attrs: HashMap<String, String>,
    pub children: Vec<XmlNode>,
    pub text: String,
}

impl XmlNode {
    pub fn find_all<'a>(&'a self, local_name: &str, out: &mut Vec<&'a XmlNode>) {
        for child in &self.children {
            if child.name == local_name {
                out.push(child);
            }
            child.find_all(local_name, out);
        }
    }

    pub fn first_text(&self, local_name: &str) -> Option<&str> {
        let mut found = Vec::new();
        self.find_all(local_name, &mut found);
        found
            .into_iter()
            .next()
            .map(|n| n.text.trim())
            .filter(|s| !s.is_empty())
    }

    pub fn direct_text(&self, local_name: &str) -> Option<&str> {
        self.children
            .iter()
            .find(|c| c.name == local_name)
            .map(|c| c.text.trim())
            .filter(|s| !s.is_empty())
    }
}

fn local_name(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    s.rsplit(':').next().unwrap_or(&s).to_string()
}

/// Parses bounded XML without DTD/entity expansion.
pub fn parse_xml(source: &str) -> Result<XmlNode, String> {
    if source.len() > MAX_XML_BYTES {
        return Err("receiver XML response too large".into());
    }
    let upper = source.to_ascii_uppercase();
    if upper.contains("<!DOCTYPE") || upper.contains("<!ENTITY") {
        return Err("unsupported receiver XML (DTD/ENTITY rejected)".into());
    }

    let mut reader = Reader::from_str(source);
    reader.config_mut().trim_text(false);
    let mut stack = vec![XmlNode::default()];

    loop {
        match reader
            .read_event()
            .map_err(|e| format!("XML parse error: {e}"))?
        {
            Event::Start(ev) => {
                if stack.len() >= MAX_XML_DEPTH {
                    return Err("receiver XML too deep".into());
                }
                let mut node = XmlNode {
                    name: local_name(ev.name().as_ref()),
                    ..Default::default()
                };
                for attr in ev.attributes().flatten() {
                    let key = local_name(attr.key.as_ref());
                    if let Ok(val) =
                        attr.decoded_and_normalized_value(XmlVersion::Implicit1_0, reader.decoder())
                    {
                        node.attrs.insert(key, val.into_owned());
                    }
                }
                stack.push(node);
            }
            Event::Empty(ev) => {
                let mut node = XmlNode {
                    name: local_name(ev.name().as_ref()),
                    ..Default::default()
                };
                for attr in ev.attributes().flatten() {
                    let key = local_name(attr.key.as_ref());
                    if let Ok(val) =
                        attr.decoded_and_normalized_value(XmlVersion::Implicit1_0, reader.decoder())
                    {
                        node.attrs.insert(key, val.into_owned());
                    }
                }
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                }
            }
            Event::Text(ev) => {
                if let Ok(decoded) = ev.decode() {
                    let text = quick_xml::escape::unescape(&decoded)
                        .map(|c| c.into_owned())
                        .unwrap_or_else(|_| decoded.into_owned());
                    if let Some(parent) = stack.last_mut() {
                        parent.text.push_str(&text);
                    }
                }
            }
            Event::CData(ev) => {
                if let Some(parent) = stack.last_mut() {
                    parent.text.push_str(&String::from_utf8_lossy(ev.as_ref()));
                }
            }
            Event::End(_) => {
                if stack.len() < 2 {
                    return Err("malformed receiver XML".into());
                }
                let finished = stack.pop().unwrap();
                stack.last_mut().unwrap().children.push(finished);
            }
            Event::Eof => break,
            _ => {}
        }
    }

    if stack.len() != 1 {
        return Err("incomplete receiver XML".into());
    }
    Ok(stack.pop().unwrap())
}

pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("upnp http client")
}

/// Reads an HTTP response body up to [`MAX_XML_BYTES`], rejecting oversized
/// payloads before buffering them into memory.
async fn read_bounded_xml(mut resp: reqwest::Response, context: &str) -> Result<String, String> {
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_XML_BYTES as u64)
    {
        return Err(format!("{context} failed: receiver XML response too large"));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("{context} read failed: {e}"))?
    {
        if chunk.len() > MAX_XML_BYTES.saturating_sub(bytes.len()) {
            return Err(format!("{context} failed: receiver XML response too large"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub async fn soap_action(
    client: &reqwest::Client,
    control_url: &str,
    service_type: &str,
    action: &str,
    args: &[(&str, &str)],
) -> Result<XmlNode, String> {
    let url = validate_lan_url(control_url, None)?;
    let body = build_soap_envelope(service_type, action, args);
    let resp = client
        .post(&url)
        .header("Content-Type", r#"text/xml; charset="utf-8""#)
        .header("SOAPAction", format!(r#""{service_type}#{action}""#))
        .body(body)
        .send()
        .await
        .map_err(|e| format!("SOAP {action} request failed: {e}"))?;

    let status = resp.status();
    let text = read_bounded_xml(resp, &format!("SOAP {action}")).await?;
    soap_response(action, status, &text)
}

fn soap_response(action: &str, status: reqwest::StatusCode, text: &str) -> Result<XmlNode, String> {
    let doc = parse_xml(text).map_err(|e| format!("SOAP {action} response failed: {e}"))?;
    let mut faults = Vec::new();
    doc.find_all("Fault", &mut faults);
    if !status.is_success() || !faults.is_empty() {
        let msg = doc
            .first_text("errorDescription")
            .or_else(|| doc.first_text("faultstring"))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("receiver HTTP {status}"));
        let code = doc
            .first_text("errorCode")
            .and_then(|n| n.parse::<u32>().ok());
        return Err(match code {
            Some(code) => format!("{action} failed (UPnP {code}): {msg}"),
            None => format!("{action} failed: {msg}"),
        });
    }
    Ok(doc)
}

/// Fetches and parses a UPnP device description XML from a LAN `Location` URL.
pub async fn describe(
    client: &reqwest::Client,
    location: &str,
) -> Result<Option<UpnpDevice>, String> {
    let url = validate_lan_url(location, None)?;
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("describe {url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("describe HTTP {}", resp.status()));
    }
    let text = read_bounded_xml(resp, "describe").await?;
    parse_device_description(&url, &text)
}

pub fn parse_device_description(
    location: &str,
    xml_text: &str,
) -> Result<Option<UpnpDevice>, String> {
    let doc = parse_xml(xml_text)?;
    let mut devices = Vec::new();
    doc.find_all("device", &mut devices);

    let device = devices
        .iter()
        .copied()
        .find(|d| {
            d.direct_text("deviceType")
                .is_some_and(|t| t.contains("MediaRenderer") || t.contains("ZonePlayer"))
        })
        .or_else(|| {
            devices.iter().copied().find(|d| {
                let mut svcs = Vec::new();
                d.find_all("service", &mut svcs);
                svcs.iter().any(|s| {
                    s.direct_text("serviceType")
                        .is_some_and(|t| t.contains("AVTransport"))
                })
            })
        });

    let Some(device) = device else {
        return Ok(None);
    };

    let base = doc.first_text("URLBase").unwrap_or(location);
    let mut services = HashMap::new();
    let mut svc_nodes = Vec::new();
    device.find_all("service", &mut svc_nodes);
    for svc in svc_nodes {
        let Some(stype) = svc.direct_text("serviceType") else {
            continue;
        };
        let Some(ctrl) = svc.direct_text("controlURL") else {
            continue;
        };
        let short = stype.split(':').rev().nth(1).unwrap_or("");
        if short.is_empty() {
            continue;
        }
        if let Ok(resolved) = validate_lan_url(ctrl, Some(base)) {
            services.insert(
                short.to_string(),
                UpnpService {
                    service_type: stype.to_string(),
                    control_url: resolved,
                },
            );
        }
    }

    if !services.contains_key("AVTransport") {
        return Ok(None);
    }

    let parsed_loc = reqwest::Url::parse(location).map_err(|e| format!("location url: {e}"))?;
    let host: Ipv4Addr = parsed_loc
        .host_str()
        .and_then(|h| h.parse().ok())
        .ok_or("location missing IPv4 host")?;

    let manufacturer = device
        .direct_text("manufacturer")
        .or_else(|| doc.first_text("manufacturer"))
        .unwrap_or("");
    let udn = device
        .direct_text("UDN")
        .or_else(|| doc.first_text("UDN"))
        .unwrap_or("");
    let sonos = manufacturer.to_ascii_lowercase().contains("sonos")
        || services.contains_key("ZoneGroupTopology");
    let name = device
        .direct_text("roomName")
        .or_else(|| doc.first_text("roomName"))
        .or_else(|| device.direct_text("friendlyName"))
        .or_else(|| doc.first_text("friendlyName"))
        .map(str::to_owned)
        .unwrap_or_else(|| host.to_string());
    let model = device
        .direct_text("modelName")
        .or_else(|| doc.first_text("modelName"))
        .unwrap_or("")
        .to_string();

    let id = if udn.is_empty() {
        format!("upnp:{location}")
    } else {
        format!("upnp:{udn}")
    };
    let uuid = udn.strip_prefix("uuid:").unwrap_or(udn).to_string();

    Ok(Some(UpnpDevice {
        id,
        uuid,
        name,
        model,
        host,
        sonos,
        group_members: 1,
        location: location.to_string(),
        services,
    }))
}

/// For Sonos speakers, resolves the active group coordinator without regrouping.
pub async fn resolve_coordinator(
    client: &reqwest::Client,
    device: &UpnpDevice,
) -> Result<UpnpDevice, String> {
    if !device.sonos {
        return Ok(device.clone());
    }
    let Some(zg) = device.services.get("ZoneGroupTopology") else {
        return Ok(device.clone());
    };
    let resp = soap_action(
        client,
        &zg.control_url,
        &zg.service_type,
        "GetZoneGroupState",
        &[],
    )
    .await?;
    let Some(state_xml) = resp.first_text("ZoneGroupState") else {
        return Ok(device.clone());
    };
    let Some((coord_uuid, coord_location, member_count)) =
        parse_sonos_coordinator(state_xml, &device.uuid)?
    else {
        return Ok(device.clone());
    };

    let mut target = if coord_uuid == device.uuid {
        device.clone()
    } else {
        describe(client, &coord_location)
            .await?
            .ok_or("Sonos group coordinator could not be described")?
    };
    target.id = device.id.clone();
    target.group_members = member_count;
    target.name = if member_count > 1 {
        format!("{} ({} rooms)", device.name, member_count)
    } else {
        device.name.clone()
    };
    Ok(target)
}

pub fn parse_sonos_coordinator(
    zone_group_state_xml: &str,
    member_uuid: &str,
) -> Result<Option<(String, String, usize)>, String> {
    let doc = parse_xml(zone_group_state_xml)?;
    let mut groups = Vec::new();
    doc.find_all("ZoneGroup", &mut groups);
    for group in groups {
        let mut members = Vec::new();
        group.find_all("ZoneGroupMember", &mut members);
        let contains_device = members
            .iter()
            .any(|m| m.attrs.get("UUID").map(String::as_str) == Some(member_uuid));
        if !contains_device {
            continue;
        }
        let Some(coord_uuid) = group.attrs.get("Coordinator") else {
            return Ok(None);
        };
        let Some(master) = members
            .iter()
            .find(|m| m.attrs.get("UUID") == Some(coord_uuid))
        else {
            return Ok(None);
        };
        let Some(location) = master.attrs.get("Location") else {
            return Ok(None);
        };
        // Exclude invisible satellite/subwoofer members when counting rooms.
        let visible_count = members
            .iter()
            .filter(|m| m.attrs.get("Invisible").map(String::as_str) != Some("1"))
            .count()
            .max(1);
        return Ok(Some((coord_uuid.clone(), location.clone(), visible_count)));
    }
    Ok(None)
}

/// Probes Sonos's built-in `/getaa?u=<media_url>` endpoint for embedded cover art
/// (useful for local files where Sonos refuses unencrypted LAN cover URLs).
pub async fn probe_sonos_artwork(
    client: &reqwest::Client,
    av_control_url: &str,
    media_url: &str,
) -> Option<String> {
    let base = reqwest::Url::parse(av_control_url).ok()?;
    let mut url = base.join("/getaa").ok()?;
    url.query_pairs_mut().append_pair("u", media_url);
    let resp = client
        .get(url.clone())
        .timeout(Duration::from_millis(800))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase();
    if ctype == "image/jpeg" || ctype == "image/png" {
        let mut rel = url.path().to_string();
        if let Some(q) = url.query() {
            rel.push('?');
            rel.push_str(q);
        }
        Some(rel)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samsung_d_profile_uses_the_regional_model_code_only() {
        let desc = r#"<root><device>
            <deviceType>urn:schemas-upnp-org:device:MediaRenderer:1</deviceType>
            <friendlyName>[TV]</friendlyName><modelName>UA46D6600</modelName>
            <serviceList><service>
                <serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType>
                <controlURL>/AVTransport</controlURL>
            </service></serviceList>
        </device></root>"#;
        let mut device = parse_device_description("http://192.168.1.45/desc.xml", desc)
            .unwrap()
            .unwrap();
        assert!(device.is_samsung_d_tv());
        for model in ["UE55D7000LSXXN", "UN40D6000", " ua46d6600wm "] {
            device.model = model.into();
            assert!(device.is_samsung_d_tv(), "{model}");
        }
        device.sonos = true;
        assert!(!device.is_samsung_d_tv());
        device.sonos = false;
        for model in [
            "",
            "TV",
            "UA46D660",
            "UA46D66000",
            "UA46F6600",
            "AV46D6600",
            "UE4AD6600",
            "UN55D600A",
            "UA46D6600 speaker",
        ] {
            device.model = model.into();
            assert!(!device.is_samsung_d_tv(), "{model}");
        }
    }

    #[test]
    fn action_and_receiver_code_survive_a_soap_fault() {
        let response = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
            <s:Body><s:Fault><faultstring>UPnPError</faultstring><detail>
            <UPnPError xmlns="urn:schemas-upnp-org:control-1-0">
                <errorCode>714</errorCode><errorDescription>Illegal MIME-type</errorDescription>
            </UPnPError></detail></s:Fault></s:Body></s:Envelope>"#;
        for status in [
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            reqwest::StatusCode::OK,
        ] {
            let err = soap_response("SetAVTransportURI", status, response).unwrap_err();
            assert_eq!(
                err,
                "SetAVTransportURI failed (UPnP 714): Illegal MIME-type"
            );
        }
    }

    #[test]
    fn parses_sonos_description_and_coordinator() {
        let desc = r#"<?xml version="1.0"?>
        <root xmlns="urn:schemas-upnp-org:device-1-0">
          <device>
            <deviceType>urn:schemas-upnp-org:device:ZonePlayer:1</deviceType>
            <friendlyName>192.168.1.45 - Sonos One</friendlyName>
            <roomName>Living Room</roomName>
            <manufacturer>Sonos, Inc.</manufacturer>
            <modelName>Sonos One</modelName>
            <UDN>uuid:RINCON_1111</UDN>
            <serviceList>
              <service>
                <serviceType>urn:schemas-upnp-org:service:ZoneGroupTopology:1</serviceType>
                <controlURL>/ZoneGroupTopology/Control</controlURL>
              </service>
            </serviceList>
            <deviceList>
              <device>
                <deviceType>urn:schemas-upnp-org:device:MediaRenderer:1</deviceType>
                <serviceList>
                  <service>
                    <serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType>
                    <controlURL>/MediaRenderer/AVTransport/Control</controlURL>
                  </service>
                  <service>
                    <serviceType>urn:schemas-upnp-org:service:GroupRenderingControl:1</serviceType>
                    <controlURL>/MediaRenderer/GroupRenderingControl/Control</controlURL>
                  </service>
                </serviceList>
              </device>
            </deviceList>
          </device>
        </root>"#;

        let dev =
            parse_device_description("http://192.168.1.45:1400/xml/device_description.xml", desc)
                .unwrap()
                .unwrap();
        assert!(dev.sonos);
        assert_eq!(dev.name, "Living Room");
        assert_eq!(dev.uuid, "RINCON_1111");
        assert!(dev.services.contains_key("AVTransport"));
        assert!(dev.services.contains_key("GroupRenderingControl"));
        assert!(dev.services.contains_key("ZoneGroupTopology"));

        let zgs = r#"<ZoneGroupState><ZoneGroups>
            <ZoneGroup Coordinator="RINCON_2222" ID="RINCON_2222:1">
                <ZoneGroupMember UUID="RINCON_1111" Location="http://192.168.1.45:1400/xml/device_description.xml" ZoneName="Living Room"/>
                <ZoneGroupMember UUID="RINCON_2222" Location="http://192.168.1.127:1400/xml/device_description.xml" ZoneName="Kitchen"/>
            </ZoneGroup>
        </ZoneGroups></ZoneGroupState>"#;
        let (coord, loc, count) = parse_sonos_coordinator(zgs, "RINCON_1111")
            .unwrap()
            .unwrap();
        assert_eq!(coord, "RINCON_2222");
        assert_eq!(loc, "http://192.168.1.127:1400/xml/device_description.xml");
        assert_eq!(count, 2);
    }

    #[tokio::test]
    async fn read_bounded_xml_enforces_max_xml_bytes() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        fn serve_once(response: Vec<u8>) -> String {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            std::thread::spawn(move || {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let _ = stream.write_all(&response);
                let _ = stream.flush();
            });
            format!("http://{addr}/")
        }

        let client = http_client();

        // Valid response within limit succeeds.
        let url = serve_once(
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n<ok/>".to_vec(),
        );
        let resp = client.get(url).send().await.unwrap();
        assert_eq!(read_bounded_xml(resp, "describe").await.unwrap(), "<ok/>");

        // Exact MAX_XML_BYTES boundary succeeds.
        let mut exact = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {MAX_XML_BYTES}\r\nConnection: close\r\n\r\n"
        )
        .into_bytes();
        exact.resize(exact.len() + MAX_XML_BYTES, b'a');
        let resp = client.get(serve_once(exact)).send().await.unwrap();
        let body = read_bounded_xml(resp, "describe").await.unwrap();
        assert_eq!(body.len(), MAX_XML_BYTES);

        // Oversized Content-Length is rejected immediately before reading the body.
        let over = MAX_XML_BYTES + 1;
        let url = serve_once(
            format!("HTTP/1.1 200 OK\r\nContent-Length: {over}\r\nConnection: close\r\n\r\n")
                .into_bytes(),
        );
        let resp = client.get(url).send().await.unwrap();
        let err = read_bounded_xml(resp, "describe").await.unwrap_err();
        assert!(err.contains("too large"), "unexpected error: {err}");

        // Oversized chunked stream (no Content-Length) is rejected as soon as the limit is crossed.
        let mut chunked =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
        let half = MAX_XML_BYTES / 2 + 128;
        let piece = vec![b'x'; half];
        for _ in 0..2 {
            chunked.extend_from_slice(format!("{half:x}\r\n").as_bytes());
            chunked.extend_from_slice(&piece);
            chunked.extend_from_slice(b"\r\n");
        }
        chunked.extend_from_slice(b"0\r\n\r\n");
        let resp = client.get(serve_once(chunked)).send().await.unwrap();
        let err = read_bounded_xml(resp, "SOAP Browse").await.unwrap_err();
        assert!(
            err.contains("SOAP Browse") && err.contains("too large"),
            "unexpected error: {err}"
        );
    }
}
