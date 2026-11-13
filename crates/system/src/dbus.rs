use std::collections::HashMap;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

type Props = HashMap<String, OwnedValue>;
pub(crate) type Managed = HashMap<OwnedObjectPath, HashMap<String, Props>>;

pub(crate) fn string(props: &Props, name: &str) -> Option<String> {
    props
        .get(name)
        .and_then(|v| String::try_from(v.clone()).ok())
}

pub(crate) fn flag(props: &Props, name: &str) -> bool {
    props
        .get(name)
        .and_then(|v| bool::try_from(v.clone()).ok())
        .unwrap_or(false)
}

pub(crate) fn managed(conn: &Connection, service: &str) -> zbus::Result<Managed> {
    Proxy::new(conn, service, "/", "org.freedesktop.DBus.ObjectManager")?
        .call("GetManagedObjects", &())
}
