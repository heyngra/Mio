use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use futures::future::{BoxFuture, join_all};
use tracing::debug;

pub type Resolver =
    Arc<dyn Fn(String) -> BoxFuture<'static, anyhow::Result<Vec<IpAddr>>> + Send + Sync>;

pub(crate) struct HttpResolver(pub Resolver);

impl reqwest::dns::Resolve for HttpResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let lookup = (self.0)(name.as_str().to_owned());
        Box::pin(async move {
            let ips = lookup.await?;
            Ok(Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0))) as reqwest::dns::Addrs)
        })
    }
}

async fn pin_udp_tracker(resolver: &Resolver, mut url: url::Url) -> Option<url::Url> {
    let host = match url.host() {
        Some(url::Host::Domain(host))
            if url.scheme() == "udp" && host.parse::<IpAddr>().is_err() =>
        {
            host.to_owned()
        }
        _ => return Some(url),
    };
    match resolver(host.clone()).await {
        Ok(ips) => {
            url.set_ip_host(*ips.first()?).ok()?;
            Some(url)
        }
        Err(e) => {
            debug!(host, "dropping udp tracker: {e:#}");
            None
        }
    }
}

pub async fn pin_udp_trackers(resolver: &Resolver, trackers: Vec<url::Url>) -> Vec<url::Url> {
    join_all(
        trackers
            .into_iter()
            .map(|url| pin_udp_tracker(resolver, url)),
    )
    .await
    .into_iter()
    .flatten()
    .collect()
}

async fn pin_node(resolver: &Resolver, addr: String) -> Vec<String> {
    let Some((host, port)) = addr.rsplit_once(':') else {
        return Vec::new();
    };
    let Ok(port) = port.parse::<u16>() else {
        return Vec::new();
    };
    match resolver(host.trim_matches(['[', ']']).to_owned()).await {
        Ok(ips) => ips
            .into_iter()
            .map(|ip| SocketAddr::new(ip, port).to_string())
            .collect(),
        Err(e) => {
            debug!(host, "dropping dht bootstrap node: {e:#}");
            Vec::new()
        }
    }
}

pub async fn pin_bootstrap(resolver: &Resolver, addrs: Vec<String>) -> Vec<String> {
    join_all(addrs.into_iter().map(|addr| pin_node(resolver, addr)))
        .await
        .into_iter()
        .flatten()
        .collect()
}
