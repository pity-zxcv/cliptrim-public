//! storage の具象実装を media の trait（`ExportTransactionFactory` /
//! `OutputReceiptSink`）に合わせるアダプタ。cli の `export_cmd.rs` にあった
//! ものを、画面 Backend とも共有するためここへ移した。

use std::sync::Arc;

use uuid::Uuid;

use cliptrim_core::OutputReceipt;
use cliptrim_media::export::contracts::{
    CommittedOutput, ExportTransaction, ExportTransactionFactory, OutputReceiptSink, PersistRecord,
};
use cliptrim_media::win32::Win32FileIdentity;
use cliptrim_storage::domain;
use cliptrim_storage::receipts::OutputReceiptStore;
use cliptrim_storage::transaction::{self, ExportTransactionFactory as StorageTransactionFactory};

/// storage の `ExportTransaction` を media の trait に合わせる。
pub struct TransactionAdapter(pub transaction::ExportTransaction);

impl ExportTransaction for TransactionAdapter {
    fn partial_path(&self) -> &str {
        self.0.partial_path()
    }

    fn desired_file_name(&self) -> &str {
        self.0.desired_file_name()
    }

    fn commit(
        &mut self,
        mut persist_record: Option<PersistRecord<'_>>,
    ) -> std::io::Result<CommittedOutput> {
        // storage 側の closure から media 側の型へ橋渡しする。
        let mut bridge = |committed: &domain::CommittedOutput| -> std::io::Result<()> {
            if let Some(record) = persist_record.as_deref_mut() {
                let media_committed = CommittedOutput {
                    path: committed.path.clone(),
                    file_name: committed.file_name.clone(),
                    identity: Win32FileIdentity {
                        volume_serial: committed.identity.volume_serial.clone(),
                        file_id: committed.identity.file_id.clone(),
                        size: committed.identity.size,
                        last_write_utc_ticks: committed.identity.last_write_utc_ticks,
                        captured_at_utc_ticks: committed.identity.captured_at_utc_ticks,
                    },
                };
                record(&media_committed)?;
            }
            Ok(())
        };
        let committed = self.0.commit(Some(&mut bridge))?;
        Ok(CommittedOutput {
            path: committed.path,
            file_name: committed.file_name,
            identity: Win32FileIdentity {
                volume_serial: committed.identity.volume_serial,
                file_id: committed.identity.file_id,
                size: committed.identity.size,
                last_write_utc_ticks: committed.identity.last_write_utc_ticks,
                captured_at_utc_ticks: committed.identity.captured_at_utc_ticks,
            },
        })
    }

    fn abort(&mut self) -> std::io::Result<()> {
        self.0.abort()
    }
}

/// storage の `ExportTransactionFactory` を media の trait に合わせる。
pub struct TransactionFactoryAdapter {
    inner: StorageTransactionFactory,
}

impl TransactionFactoryAdapter {
    pub fn new(inner: StorageTransactionFactory) -> Self {
        Self { inner }
    }
}

impl ExportTransactionFactory for TransactionFactoryAdapter {
    fn begin(
        &self,
        output_directory: &str,
        plan_id: &str,
        range_id: Uuid,
        desired_file_name: &str,
    ) -> std::io::Result<Box<dyn ExportTransaction>> {
        self.inner
            .begin(output_directory, plan_id, range_id, desired_file_name)
            .map(|txn| Box::new(TransactionAdapter(txn)) as Box<dyn ExportTransaction>)
    }
}

/// `OutputReceiptStore` を media の `OutputReceiptSink` に合わせる
///（committed_at の型だけ変換。フィールドの意味は同じ）。
pub struct ReceiptSinkAdapter {
    inner: Arc<OutputReceiptStore>,
}

impl ReceiptSinkAdapter {
    pub fn new(inner: Arc<OutputReceiptStore>) -> Self {
        Self { inner }
    }
}

impl OutputReceiptSink for ReceiptSinkAdapter {
    fn save(&self, receipt: &OutputReceipt) -> std::io::Result<()> {
        self.inner.save(&crate::convert::to_domain_receipt(receipt))
    }
}
