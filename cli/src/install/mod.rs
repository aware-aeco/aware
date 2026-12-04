//! Install agents + apps into `~/.aware/`.

pub mod bundle;
pub mod integrity;
pub mod local;
pub(crate) mod ops;
pub mod provenance;
pub mod registry;
pub mod rename;
pub mod store_only;
pub mod swap;
pub mod uninstall;

pub use bundle::install_bundle;
pub(crate) use local::install_agent_from_path;
pub use local::install_app_from_path;
pub use provenance::InstallSource;
pub use registry::RegistryOutcome;
pub use registry::install_agent_from_registry;
pub use registry::update_agent_from_registry;
pub use rename::{LockOutcome, duplicate_app, rename_app};
pub(crate) use uninstall::uninstall_agent;
pub use uninstall::uninstall_app;
