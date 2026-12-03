pub mod cn_format;
pub mod duck_store;
pub mod io_export;
pub mod io_import;
pub mod meta_store;

pub use duck_store::{DuckReadConnections, DuckStore, quote_ident};
pub use io_import::{
    DirectDuckFile, DiscoveredImportSource, ParsedRawSheet, RawCell, detect_header_row,
    discover_file_sources, expand_import_paths, is_supported_tabular_path, parse_clipboard_grid,
    sanitize_table_name,
};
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

