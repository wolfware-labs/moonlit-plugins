//! Moonlit first-party `github` plugin. Calls the GitHub REST API via the host
//! HTTP capability; one component instance per pipeline run holds `GithubShared`.

mod api;
mod commit_files;
mod config;
mod context;
mod create_release;
mod related_items;
mod write_variables;

use moonlit_pdk::prelude::*;

use commit_files::CommitFiles;
use config::GithubPluginConfig;
use context::GithubShared;
use create_release::CreateRelease;
use related_items::RelatedItems;
use write_variables::WriteVariables;

moonlit_plugin! {
    name: "github",
    icon: "icon.png",
    config: GithubPluginConfig,
    state: GithubShared,
    middlewares: [RelatedItems, CreateRelease, WriteVariables, CommitFiles],
}

/// What `benches/` calls. The modules stay private; only this feature opens them.
#[cfg(feature = "bench")]
pub mod bench {
    pub use crate::config::GithubPluginConfig;
    pub use crate::context::GithubShared;
    pub use crate::create_release::CreateRelease;
    pub use crate::related_items::RelatedItems;
    pub use crate::write_variables::WriteVariables;
}
