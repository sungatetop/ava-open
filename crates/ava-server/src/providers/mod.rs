//! Provider 路由与密钥校验（阶段 B）。

pub mod bootstrap;
pub mod modality_handlers;
pub mod model_store;
pub mod provider_catalog;
pub mod router;
pub mod store;
pub mod verify;

pub use bootstrap::bootstrap;
pub use model_store::{
    kind_from_str, kind_to_str, model_or_group_key, model_secret_key, ModelPatch, ModelRecord,
    ModelStore, ModelStoreError, ProviderRow,
};
pub use provider_catalog::{seed_builtin_providers, SUPPORTED_PROTOCOLS};
pub use router::{build_openai_provider, entry_from_input, ProviderConfig, ProviderRouter};
pub use store::ProviderStore;
pub use verify::{verify_openai_key, VerifyResult};
