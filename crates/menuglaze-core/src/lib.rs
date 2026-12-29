pub mod config;
pub mod context;
pub mod default_config;
pub mod lazy_plan;
pub mod matcher;
pub mod planner;
pub mod unified;

pub use config::{Config, ConfigError};
pub use context::{SceneContext, SceneKind};
pub use lazy_plan::{
    candidate_applies_to_scene, desired_blocked_clsids, plan_lazy, HandlerCandidate, LazyPlan,
    LazyPlanGroup,
};
pub use planner::{plan_menu, CompiledConfig, MenuItemMeta, MenuPlan, Placement, PlannedGroup};
