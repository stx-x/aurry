pub mod cn_format;
pub mod duck_store;
pub mod meta_store;

pub use duck_store::{DuckStore, quote_ident};
pub use meta_store::MetaStore;

/// 会话级敏感密钥/口令内存守护容器（析构时自动物理覆写清零，零内存残留）
#[derive(Clone, zeroize::Zeroize, zeroize::ZeroizeOnDrop)]
pub struct EphemeralSecret(String);

impl EphemeralSecret {
    pub fn new(secret: impl Into<String>) -> Self {
        Self(secret.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

