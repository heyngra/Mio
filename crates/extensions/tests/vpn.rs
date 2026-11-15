mod common;

use common::Server;
use mio_extensions::http::{self, Http};
use mio_http::tunnel::{self, Via};

#[test]
fn extension_requests_follow_the_torrent_route_and_never_fall_back() {
    let server = Server::start();
    server.text("/search", "found");
    let http = Http::default();
    let url = server.url("/search");

    assert_eq!(http.get_text(&url).unwrap().as_deref(), Some("found"));

    tunnel::set_via(Via::Blocked, &[]);
    let before = http::reach();
    let blocked = http.get_text(&url).unwrap_err();
    assert_eq!(blocked.to_string(), "VPN not connected");
    assert_eq!(
        http::unreachable_since(before).as_deref(),
        Some("VPN not connected")
    );

    tunnel::set_via(Via::Tunnel("mio-test-absent"), &[]);
    assert!(http.get_text(&url).is_err());
    assert!(
        http.get_text("http://tracker-site.example.org/search")
            .is_err()
    );

    assert_eq!(server.hit_count("/search"), 1);

    tunnel::set_via(Via::Direct, &[]);
    assert_eq!(http.get_text(&url).unwrap().as_deref(), Some("found"));
    assert_eq!(http::unreachable_since(before), None);
}
