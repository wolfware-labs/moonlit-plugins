//! Moonlit first-party `gitlab` plugin. Calls the GitLab REST API v4 via the host
//! HTTP capability; one component instance per pipeline run holds `GitlabShared`.

mod api;
mod config;
mod context;
mod create_release;
mod related_items;
mod write_variables;

use moonlit_pdk::prelude::*;

use config::GitlabPluginConfig;
use context::GitlabShared;
use create_release::CreateRelease;
use related_items::RelatedItems;
use write_variables::WriteVariables;

moonlit_plugin! {
    name: "gitlab",
    icon: "icon.png",
    config: GitlabPluginConfig,
    state: GitlabShared,
    middlewares: [RelatedItems, CreateRelease, WriteVariables],
}

/// What `benches/` calls. The modules stay private; only this feature opens them.
#[cfg(feature = "bench")]
pub mod bench {
    pub use crate::config::GitlabPluginConfig;
    pub use crate::context::GitlabShared;
    pub use crate::create_release::CreateRelease;
    pub use crate::related_items::RelatedItems;
    pub use crate::write_variables::WriteVariables;
}
