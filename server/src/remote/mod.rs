//! Phone Remote Control relay, HTTP/2 BiDi `ConnectTarget` hub, native Cursor presence service,
//! authenticated mobile PWA API (`/remote/*`), and opt-in LAN listener lifecycle.
pub mod hub;
pub mod listener;
pub mod mobile_api;
pub mod presence;
pub mod proto;

pub use hub::{
    discover_lan_ipv4_addresses, PairingCodeInfo, RemoteDeviceInfo, RemoteHub, RemoteTargetInfo,
};
pub use listener::{RemoteListenerRuntime, RemoteStatus};
pub use presence::{is_presence_unary_path, PRESENCE_UNARY_PATHS};
pub use proto::CONNECT_TARGET_PATH;
