// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

use super::{
    ArchiveOpeningError, ArchivePool, IndexedArchive, PooledArchive, get_from_archive, normalize_supported_content,
    resolve_archive_path, with_normalized_json_reader,
};
use crate::{
    processor::{DataSource, SourceContext, StreamingDataSource},
    receiver::{MissingSource, Receive, ReceiveMultiple, ReceiveRaw, SourceInstance},
};
use bytes::Bytes;
use eyre::{Result, eyre};
use futures::stream::BoxStream;
use serde::de::DeserializeOwned;
use std::{
    io::{BufReader, Cursor, Read},
    path::PathBuf,
    sync::Arc,
    sync::OnceLock,
};
use zip::ZipArchive;

type ArchiveCursor = BufReader<Cursor<Bytes>>;
#[derive(Clone)]
pub struct ArchiveBytesReceiver {
    bytes: Bytes,
    pool: Arc<ArchivePool<ArchiveCursor>>,
    subdir: Option<PathBuf>,
    source_product: Arc<OnceLock<&'static str>>,
    scrubbed: bool,
    filename: Option<String>,
}

impl ArchiveBytesReceiver {
    fn open_archive(&self) -> Result<PooledArchive<ArchiveCursor>> {
        ArchivePool::checkout(&self.pool, || {
            Ok(ZipArchive::new(BufReader::new(Cursor::new(self.bytes.clone())))?)
        })
    }
}

/// A receiver for the Elastic Upload Service (https://upload.elastic.co).
/// This will download the archive on first use and cache it in memory.
impl Receive for ArchiveBytesReceiver {
    async fn collection_date(&self) -> String {
        chrono::Utc::now().to_rfc3339()
    }

    async fn is_connected(&self) -> bool {
        true
    }

    fn filename(&self) -> Option<String> {
        self.filename.clone()
    }

    /// Read the type's file from the in-memory archive
    async fn get<T>(&self) -> Result<T>
    where
        T: DataSource + DeserializeOwned,
    {
        let mut archive = self.open_archive()?;
        let ctx = self.source_context()?;
        get_from_archive::<BufReader<Cursor<Bytes>>, T>(
            &mut archive,
            self.subdir.as_ref(),
            &ctx,
            self.scrubbed,
            ArchiveOpeningError::MemoryContext,
        )
    }

    async fn get_stream<T>(&self) -> Result<BoxStream<'static, Result<T::Item>>>
    where
        T: StreamingDataSource + DeserializeOwned,
        T::Item: DeserializeOwned + Send + 'static,
    {
        let ctx = self.source_context()?;
        let archive = self.open_archive()?;
        super::get_stream_from_archive::<ArchiveCursor, T>(archive, self.subdir.clone(), ctx, self.scrubbed).await
    }
}

impl ReceiveRaw for ArchiveBytesReceiver {
    async fn get_raw<T>(&self) -> Result<String>
    where
        T: DataSource,
    {
        let mut archive = self.open_archive()?;
        let ctx = self.source_context()?;
        let source_paths = T::candidate_source_file_paths(&ctx)?;
        let mut last_resolve_error = None;

        for source_path in source_paths {
            match resolve_archive_path(self.subdir.as_ref(), &mut archive, &source_path) {
                Ok(filename) => {
                    if self.scrubbed {
                        tracing::debug!("Reading {} (scrubbed mode)", filename);
                    } else {
                        tracing::debug!("Reading {}", filename);
                    }

                    let file = match archive.by_name(&filename) {
                        Ok(file) => file,
                        Err(err) => return Err(eyre!("Failed to read file {filename} from archive: {err}")),
                    };
                    let mut reader = BufReader::new(file);
                    let mut data = String::new();
                    reader.read_to_string(&mut data)?;

                    if self.scrubbed {
                        let transformed = normalize_supported_content(&filename, data)?;
                        if transformed.supported {
                            tracing::debug!(
                                "Unscrubbed {} address fields in {}",
                                transformed.transformed_fields,
                                filename
                            );
                        } else {
                            tracing::debug!("Scrubbed mode read {} (no normalization rules)", filename);
                        }
                        return Ok(transformed.content);
                    }

                    return Ok(data);
                }
                Err(e) => {
                    last_resolve_error = Some(e);
                    continue;
                }
            }
        }

        match last_resolve_error {
            Some(e) => Err(e),
            None => Err(eyre!("No candidate source files available for {}", T::name())),
        }
    }
}

impl ReceiveMultiple for ArchiveBytesReceiver {
    fn set_work_dir(&mut self, work_dir: &str) -> Result<()> {
        tracing::trace!("Setting subdir: {}", work_dir);
        self.subdir = Some(PathBuf::from(work_dir));
        Ok(())
    }
}

impl TryFrom<Bytes> for ArchiveBytesReceiver {
    type Error = eyre::Report;

    fn try_from(bytes: Bytes) -> Result<Self> {
        tracing::debug!("Using in-memory archive");
        let initial = IndexedArchive::new(ZipArchive::new(BufReader::new(Cursor::new(bytes.clone())))?);
        let pool = Arc::new(ArchivePool::new(initial));
        Ok(Self {
            bytes,
            pool,
            subdir: None,
            source_product: Arc::new(OnceLock::new()),
            scrubbed: false,
            filename: None,
        })
    }
}

impl std::fmt::Display for ArchiveBytesReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Archive Bytes Receiver")
    }
}

impl ArchiveBytesReceiver {
    pub async fn get_all<T>(&self) -> Result<Vec<SourceInstance<T>>>
    where
        T: DataSource + DeserializeOwned,
    {
        let mut archive = self.open_archive()?;
        let ctx = self.source_context()?;
        super::get_all_from_archive::<BufReader<Cursor<Bytes>>, T>(
            &mut archive,
            self.subdir.as_ref(),
            &ctx,
            self.scrubbed,
        )
    }

    pub(crate) fn clone_for_subdir(&self, work_dir: &str) -> Self {
        Self {
            bytes: self.bytes.clone(),
            pool: Arc::clone(&self.pool),
            subdir: Some(PathBuf::from(work_dir)),
            source_product: Arc::new(OnceLock::new()),
            scrubbed: self.scrubbed,
            filename: self.filename.clone(),
        }
    }

    pub async fn read_bundle_json<T>(&self, filename: &str) -> Result<T>
    where
        T: DeserializeOwned,
    {
        let mut archive = self.open_archive()?;
        let filename = resolve_archive_path(self.subdir.as_ref(), &mut archive, filename)?;
        tracing::debug!("Reading bundle file {}", filename);
        let mut file = match archive.by_name(&filename) {
            Ok(file) => file,
            Err(err) => return Err(eyre!("Failed to read file {filename} from archive: {err}")),
        };
        if (self.scrubbed && super::supports_json_normalization(&filename)) || file.size() > super::MAX_SLICE_READ_BYTES
        {
            let mut reader = BufReader::with_capacity(super::STREAM_BUF_CAPACITY, file);
            if !crate::receiver::source_has_json(&mut reader)? {
                return Err(MissingSource::Empty { path: filename }.into());
            }
            return with_normalized_json_reader(&filename, reader, self.scrubbed, |reader| {
                serde_json::from_reader(reader).map_err(Into::into)
            });
        }
        let mut buf = Vec::with_capacity(super::capped_prealloc_capacity(file.size()));
        file.read_to_end(&mut buf)?;
        if !super::slice_has_json(&buf) {
            return Err(MissingSource::Empty { path: filename }.into());
        }
        serde_json::from_slice(&buf).map_err(Into::into)
    }

    pub async fn list_bundle_dirs(&self, dir: &str) -> Result<Vec<String>> {
        let mut archive = self.open_archive()?;
        super::list_archive_dirs(self.subdir.as_ref(), &mut archive, dir)
    }

    pub async fn read_bundle_lines(&self, filename: &str) -> Result<BoxStream<'static, Result<String>>> {
        let archive = self.open_archive()?;
        super::read_lines_from_archive(archive, self.subdir.clone(), filename).await
    }

    /// Whether the bundle contains `dir` as a directory component within the
    /// receiver's working subdirectory. Used for platform indicators such as
    /// the `syscalls` folder.
    pub async fn has_bundle_dir(&self, dir: &str) -> bool {
        match self.open_archive() {
            Ok(archive) => {
                super::archive_has_dir(archive.file_names().filter_map(Result::ok), self.subdir.as_ref(), dir)
            }
            Err(e) => {
                tracing::debug!("Failed to open archive for has_bundle_dir: {}", e);
                false
            }
        }
    }

    pub fn set_source_product(&self, product: &'static str) -> Result<()> {
        match self.source_product.get() {
            Some(existing) if *existing != product => Err(eyre!(
                "Archive receiver source product already set to {}, cannot change to {}",
                existing,
                product
            )),
            Some(_) => Ok(()),
            None => self
                .source_product
                .set(product)
                .map_err(|_| eyre!("Failed to initialize archive receiver source product")),
        }
    }

    pub fn source_product(&self) -> Result<&'static str> {
        self.source_product
            .get()
            .copied()
            .ok_or_else(|| eyre!("Archive receiver source product is not initialized"))
    }

    pub fn source_context(&self) -> Result<SourceContext> {
        Ok(SourceContext::new(self.source_product()?, None))
    }

    pub fn set_scrubbed(&mut self, scrubbed: bool) {
        self.scrubbed = scrubbed;
    }

    pub fn set_filename(&mut self, filename: Option<String>) {
        self.filename = filename;
    }
}
