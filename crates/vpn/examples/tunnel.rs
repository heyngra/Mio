use anyhow::{Context, Result, bail};
use mio_vpn::{Conf, Scope, System, Tunnel};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut tunnel = Tunnel::new(System);
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["up", path, scope, kill] => {
            let conf = Conf::parse(&std::fs::read_to_string(path).context("read conf")?)?;
            let scope = if *scope == "all" {
                Scope::All
            } else {
                Scope::Torrents
            };
            tunnel.connect(&conf, scope, *kill == "kill")?;
        }
        ["refresh", path] => {
            let conf = Conf::parse(&std::fs::read_to_string(path).context("read conf")?)?;
            tunnel.refresh_endpoints(&conf)?;
        }
        ["down"] => tunnel.disconnect(),
        ["handshake"] => println!("{:?}", tunnel.latest_handshake()?),
        _ => {
            bail!("usage: tunnel up CONF torrents|all kill|open | refresh CONF | down | handshake")
        }
    }
    Ok(())
}
