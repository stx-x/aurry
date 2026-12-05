pub mod cn_format;
pub mod duck_filters;
pub mod duck_format;
pub mod duck_profile;
pub mod duck_read_pool;
pub mod duck_store;
pub mod io_export;
pub mod io_import;
pub mod meta_store;
pub mod sheet_query;

pub use duck_store::{
    DuckReadConnections, DuckStore, GlobalSheetSearchHit, GlobalSheetSearchResult,
    LiveGlobalFilterEvent, quote_ident,
};
pub use io_import::{
    BIG_CSV_NATIVE_THRESHOLD_BYTES, DirectDuckFile, DiscoveredImportSource, ParsedRawSheet,
    PendingExcelFile, RawCell, StreamedExcelDescriptor, detect_header_row, discover_file_sources,
    discover_file_sources_with_limits, discover_file_sources_with_temp_dir, expand_import_paths,
    expand_import_paths_with_depth, is_supported_tabular_path, parse_clipboard_grid,
    probe_native_csv_source, sanitize_table_name,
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

