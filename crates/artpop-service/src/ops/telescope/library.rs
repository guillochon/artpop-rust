//! Pinned release indexes ship with the client. Requests never pick a URL or
//! filesystem path. Only a requested payload needs the network on a cold cache.
use super::Instrument;
use crate::{Ctx, store::sha256_hex};
use artpop_core::error::{Error, ErrorCode, Result};
use serde::{Deserialize, Serialize};
use std::{io::Read, path::PathBuf, sync::OnceLock};

const MIRROR: &str = "https://github.com/johnnygreco/artpop-rust-mist-data/releases/download";

#[derive(Debug, Deserialize)]
pub(super) struct Index<T> {
    pub release: String,
    pub entries: Vec<T>,
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Asset {
    pub asset: String,
    pub bytes: usize,
    pub sha256: String,
    direct_url: Option<String>,
    wire_bytes: usize,
    wire_sha256: String,
    #[serde(default)]
    pub shape: Option<[usize; 2]>,
}

#[derive(Debug, Deserialize)]
pub(super) struct Psf {
    pub instrument: Instrument,
    pub filter: String,
    pub detector: String,
    pub kind: String,
    pub pixel_scale_arcsec: f64,
    pub native: Asset,
    pub oversampled: Option<Asset>,
    pub oversample: usize,
    pub description: String,
    pub source_url: String,
    pub original: Asset,
    pub attribution: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct Filter {
    pub instrument: Instrument,
    pub filter: String,
    pub detector: String,
    pub zero_point_ab: f64,
    pub pivot_nm: f64,
    pub sky_sb_mag_arcsec2: Option<f64>,
    pub curve: Asset,
    pub profile_id: Option<String>,
    pub collecting_area_m2: Option<f64>,
    pub source_url: String,
    pub description: String,
}

pub(super) fn psfs() -> &'static Index<Psf> {
    static INDEX: OnceLock<Index<Psf>> = OnceLock::new();
    INDEX.get_or_init(|| {
        serde_json::from_str(include_str!("../../../../../data/psf-index.json")).expect("embedded PSF index")
    })
}

pub(super) fn filters() -> &'static Index<Filter> {
    static INDEX: OnceLock<Index<Filter>> = OnceLock::new();
    INDEX.get_or_init(|| {
        serde_json::from_str(include_str!("../../../../../data/filters-index.json")).expect("embedded filter index")
    })
}

impl Asset {
    pub fn wire_len(&self) -> usize {
        self.wire_bytes
    }
    pub fn path(&self, ctx: &Ctx, release: &str) -> Result<PathBuf> {
        let base = ctx.config().data_dir.as_ref().ok_or_else(|| {
            Error::new(ErrorCode::DataMissing, "Configure --data-dir or ARTPOP_DATA_DIR for reference data.")
        })?;
        Ok(base.join("references").join(release).join(self.asset.trim_end_matches(".zst")))
    }

    pub fn id(&self, release: &str) -> String {
        format!("{release}/{}#sha256:{}", self.asset, self.sha256)
    }

    fn corrupt(&self, msg: &str) -> Error {
        Error::new(ErrorCode::DataCorrupt, format!("{}: {msg}", self.asset))
    }

    fn verify(&self, data: &[u8]) -> Result<()> {
        if data.len() != self.bytes || sha256_hex(data) != self.sha256 {
            return Err(self.corrupt("Decoded size or SHA-256 differs from the bundled index."));
        }
        Ok(())
    }

    fn decode(&self, compressed: &[u8]) -> Result<Vec<u8>> {
        if compressed.len() != self.wire_bytes || sha256_hex(compressed) != self.wire_sha256 {
            return Err(self.corrupt("Download size or SHA-256 differs from the bundled index."));
        }
        let mut decoded = Vec::with_capacity(self.bytes);
        ruzstd::decoding::StreamingDecoder::new(compressed)
            .map_err(|_| self.corrupt("Invalid Zstandard frame."))?
            .take(self.bytes as u64 + 1)
            .read_to_end(&mut decoded)
            .map_err(|_| self.corrupt("Cannot decompress asset."))?;
        self.verify(&decoded)?;
        Ok(decoded)
    }

    pub fn check_budget(&self, ctx: &Ctx) -> Result<()> {
        let bytes = self.bytes + self.wire_bytes.max(self.bytes);
        if bytes as u64 > ctx.exec.max_memory_bytes {
            return Err(Error::new(
                ErrorCode::ResourceLimit,
                format!("{} needs at least {bytes} bytes for reference data.", self.asset),
            ));
        }
        Ok(())
    }

    pub fn read(&self, ctx: &Ctx, release: &str) -> Result<Vec<u8>> {
        self.check_budget(ctx)?;
        let dest = self.path(ctx, release)?;
        ctx.note_data(self.id(release));
        match std::fs::File::open(&dest) {
            Ok(file) => {
                let mut bytes = Vec::with_capacity(self.bytes);
                file.take(self.bytes as u64 + 1).read_to_end(&mut bytes).map_err(|e| Error::io(e.to_string()))?;
                self.verify(&bytes).map_err(|e| {
                    e.with_details(serde_json::json!({
                        "cache_file":dest, "recovery":"Remove this file and fetch again with network access."
                    }))
                })?;
                return Ok(bytes);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(Error::io(e.to_string())),
        }
        if !ctx.config().allow_network {
            return Err(Error::new(
                ErrorCode::NetworkError,
                format!("{} is not cached. Run telescope.fetch online with the same data directory first.", self.asset),
            ));
        }
        let base = std::env::var("ARTPOP_REFERENCE_MIRROR").unwrap_or_else(|_| MIRROR.into());
        let url = self
            .direct_url
            .clone()
            .unwrap_or_else(|| format!("{}/{release}/{}", base.trim_end_matches('/'), self.asset));
        let agent = super::super::data::http_agent(Some(60));
        let network =
            |e: ureq::Error| Error::new(ErrorCode::NetworkError, format!("Could not fetch {}: {e}", self.asset));
        let mut response = agent.get(&url).call().map_err(network)?;
        let wire =
            response.body_mut().with_config().limit(self.wire_bytes as u64 + 1).read_to_vec().map_err(network)?;
        let bytes = if self.direct_url.is_some() {
            self.verify(&wire)?;
            wire
        } else {
            self.decode(&wire)?
        };
        super::super::artifact::write_atomic(&dest, &bytes, true)?;
        Ok(bytes)
    }
}
