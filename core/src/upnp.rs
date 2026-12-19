//! Ask the home router (UPnP) to forward the Soulseek port to this computer, so other users can
//! connect to us directly. Best effort: many routers have UPnP switched off.
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::Duration;

const SERVICES: &[&str] = &["urn:schemas-upnp-org:service:WANIPConnection:1", "urn:schemas-upnp-org:service:WANIPConnection:2", "urn:schemas-upnp-org:service:WANPPPConnection:1"];

/// (host:port, path) of a plain http:// URL.
fn split_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("http://")?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let host = if host.contains(':') { host.to_owned() } else { format!("{host}:80") };
    Some((host, path.to_owned()))
}

fn request(url: &str, method: &str, headers: &[(&str, &str)], body: &str) -> Result<(String, SocketAddr), String> {
    let (host, path) = split_url(url).ok_or("not an http URL")?;
    let addr = host.to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("bad address")?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    let _ = s.take(1 << 20).read_to_end(&mut out);
    let local = s_local(&addr)?;
    Ok((String::from_utf8_lossy(&out).into_owned(), local))
}

/// This computer's address on the router's network.
fn s_local(router: &SocketAddr) -> Result<SocketAddr, String> {
    let u = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    u.connect(router).map_err(|e| e.to_string())?;
    u.local_addr().map_err(|e| e.to_string())
}

fn tag<'a>(xml: &'a str, name: &str, from: usize) -> Option<(&'a str, usize)> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let a = xml[from..].find(&open)? + from + open.len();
    let b = xml[a..].find(&close)? + a;
    Some((xml[a..b].trim(), b))
}

pub fn map_port(port: u16) -> Result<(), String> {
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    sock.set_read_timeout(Some(Duration::from_secs(3))).ok();
    let ask = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n";
    sock.send_to(ask.as_bytes(), "239.255.255.250:1900").map_err(|e| e.to_string())?;
    let mut buf = [0u8; 2048];
    let (n, _) = sock.recv_from(&mut buf).map_err(|_| "no UPnP router answered".to_string())?;
    let reply = String::from_utf8_lossy(&buf[..n]).into_owned();
    let location = reply
        .lines()
        .find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("location")).map(|(_, v)| v.trim().to_owned()))
        .ok_or("router gave no description")?;
    let (desc, local) = request(&location, "GET", &[], "")?;
    let base = {
        let (host, _) = split_url(&location).ok_or("bad location")?;
        format!("http://{host}")
    };
    for service in SERVICES {
        let Some(at) = desc.find(&format!("<serviceType>{service}</serviceType>")) else { continue };
        let Some((control, _)) = tag(&desc, "controlURL", at) else { continue };
        let control = if control.starts_with("http") { control.to_owned() } else { format!("{base}{}{control}", if control.starts_with('/') { "" } else { "/" }) };
        let body = format!(
            "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>\
             <u:AddPortMapping xmlns:u=\"{service}\"><NewRemoteHost></NewRemoteHost><NewExternalPort>{port}</NewExternalPort><NewProtocol>TCP</NewProtocol>\
             <NewInternalPort>{port}</NewInternalPort><NewInternalClient>{}</NewInternalClient><NewEnabled>1</NewEnabled>\
             <NewPortMappingDescription>Music Downloader 98</NewPortMappingDescription><NewLeaseDuration>0</NewLeaseDuration></u:AddPortMapping></s:Body></s:Envelope>",
            local.ip()
        );
        let action = format!("\"{service}#AddPortMapping\"");
        let (resp, _) = request(&control, "POST", &[("Content-Type", "text/xml; charset=\"utf-8\""), ("SOAPAction", &action)], &body)?;
        if resp.starts_with("HTTP/1.1 200") || resp.starts_with("HTTP/1.0 200") {
            return Ok(());
        }
        return Err(format!("router refused the port: {}", resp.lines().next().unwrap_or("")));
    }
    Err("router has no port forwarding service".into())
}
