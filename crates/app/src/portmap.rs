//! Asking the router to forward a port to this computer (UPnP IGD), for
//! passive DCC, where the bot connects to us. The forwarding is removed
//! again when the [`Mapping`] is dropped, which is as soon as the bot has
//! connected: the connection itself doesn't need it.

use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::time::Duration;

use igd_next::{AddPortError, GatewayIpVersion, PortMappingProtocol, SearchOptions};

/// How long to look for the router.
const SEARCH_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the router keeps the forwarding should it not be removed (the
/// app killed, say): long enough for a slow bot to connect.
const LEASE_SECS: u32 = 3600;
const DESCRIPTION: &str = "DomLoader DCC";

/// A port the router forwards to this computer while this lives.
pub struct Mapping {
    gateway: igd_next::Gateway,
    /// The router's address on the internet, as it says.
    pub external_ip: IpAddr,
    /// The port on that address that is forwarded here.
    pub external_port: u16,
}

impl Drop for Mapping {
    fn drop(&mut self) {
        let _ = self
            .gateway
            .remove_port(PortMappingProtocol::TCP, self.external_port);
    }
}

/// Ask the router to forward TCP `port` to `port` on this computer: the
/// same port outside if it is free there, another one otherwise.
pub fn map(port: u16) -> Result<Mapping, String> {
    let mut options = SearchOptions::default();
    options.timeout = Some(SEARCH_TIMEOUT);
    options.single_search_timeout = Some(SEARCH_TIMEOUT);
    options.gateway_ip_version = GatewayIpVersion::V4;
    let gateway = igd_next::search_gateway(options)
        .map_err(|e| format!("no router answered ({e}); is UPnP on there?"))?;
    let local = SocketAddr::new(local_ip_towards(gateway.addr)?, port);
    let tcp = PortMappingProtocol::TCP;
    let add = |lease| gateway.add_port(tcp, port, local, lease, DESCRIPTION);
    // without a time limit only where the router takes nothing else: one
    // left behind (the app killed) then stays until removed on the router
    let mut lease = LEASE_SECS;
    let added = match add(lease) {
        Err(AddPortError::OnlyPermanentLeasesSupported) => {
            lease = 0;
            add(lease)
        }
        other => other,
    };
    let external_port = match added {
        Ok(()) => port,
        // the port is taken outside (by another computer here): any other,
        // with the lease the router takes
        Err(_) => match gateway.add_any_port(tcp, local, lease, DESCRIPTION) {
            // the first refusal may have been for the port, not the lease
            Err(igd_next::AddAnyPortError::OnlyPermanentLeasesSupported) if lease != 0 => {
                gateway.add_any_port(tcp, local, 0, DESCRIPTION)
            }
            other => other,
        }
        .map_err(|e| format!("the router refused to forward a port: {e}"))?,
    };
    // from here on, dropping it removes the forwarding
    let mut mapping = Mapping {
        gateway,
        external_ip: IpAddr::from([0, 0, 0, 0]),
        external_port,
    };
    mapping.external_ip = mapping
        .gateway
        .get_external_ip()
        .map_err(|e| format!("the router didn't say its address: {e}"))?;
    Ok(mapping)
}

/// The address of this computer on the network `gateway` is on.
fn local_ip_towards(gateway: SocketAddr) -> Result<IpAddr, String> {
    // connecting a UDP socket sends nothing, but picks the interface
    let socket = UdpSocket::bind(("0.0.0.0", 0)).map_err(|e| e.to_string())?;
    socket.connect(gateway).map_err(|e| e.to_string())?;
    Ok(socket.local_addr().map_err(|e| e.to_string())?.ip())
}
